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
        "tools/list" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "tools": tool_definitions()
            }
        }),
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
            warn!(method = other, "unknown MCP method");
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

fn tool_definitions() -> Value {
    let mut tools = match core_tool_definitions() {
        Value::Array(arr) => arr,
        _ => Vec::new(),
    };
    if let Value::Array(workflow) = workflow_tool_definitions() {
        tools.extend(workflow);
    }
    tools.extend(v04_tool_definitions());
    Value::Array(tools)
}

fn core_tool_definitions() -> Value {
    json!([
        {
            "name": "thread_open",
            "description": "Spawn a fresh, isolated sub-thread session for a focused task without main-chat baggage. Optionally creates an isolated Git worktree. The thread runs asynchronously and reports back via thread_done.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "title": { "type": "string", "description": "Short descriptive title for the thread" },
                    "task": { "type": "string", "description": "Complete self-contained task prompt for the fresh thread" },
                    "worktree": { "type": "boolean", "description": "Create an isolated Git worktree branch for parallel coding (default false)" }
                },
                "required": ["title", "task"]
            }
        },
        {
            "name": "thread_done",
            "description": "Mark the current thread as finished and deliver a concise summary back to the bot's Main chat.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "summary": { "type": "string", "description": "Concise summary of findings or changes for the Main chat" }
                },
                "required": ["summary"]
            }
        },
        {
            "name": "bot_message",
            "description": "Send an asynchronous message or task to another configured Hespa bot by name.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "bot_name": { "type": "string", "description": "Target bot name" },
                    "message": { "type": "string", "description": "Message or task to deliver to the target bot's Main chat" }
                },
                "required": ["bot_name", "message"]
            }
        },
        {
            "name": "history_search",
            "description": "Search persisted Hespa chat history via SQLite FTS5. Returns verbatim excerpts with session IDs and timestamps.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "FTS5 search query" },
                    "all_bots": { "type": "boolean", "description": "Search across all bots instead of only this bot (default false; only honored when the operator set `allow_cross_bot_history = true`)" },
                    "limit": { "type": "integer", "description": "Maximum hits to return (default 10, max 50)" }
                },
                "required": ["query"]
            }
        },
        {
            "name": "bot_list",
            "description": "List all configured Hespa bots and their workspaces.",
            "inputSchema": {
                "type": "object",
                "properties": {}
            }
        },
        {
            "name": "bot_create",
            "description": "Create a new Hespa bot with its own workspace, engine, and persona.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "Unique short bot name" },
                    "workspace_path": { "type": "string", "description": "Absolute directory path for the bot workspace" },
                    "engine": {
                        "type": "string",
                        "description": "Optional CLI engine backend: `claude_code` (default), `codex`, `gemini`, `antigravity` (`agy`), or `acp` (needs `acp_preset`)"
                    },
                    "acp_preset": {
                        "type": "string",
                        "description": "ACP agent preset for engine `acp`: `gemini`, `agy`, `opencode`, or `goose`"
                    },
                    "persona": { "type": "string", "description": "Optional role/persona written to CLAUDE.md if absent" }
                },
                "required": ["name", "workspace_path"]
            }
        },
        {
            "name": "nothing_to_do",
            "description": "Signal that a proactive check or heartbeat found nothing requiring user attention.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "reason": { "type": "string", "description": "Optional brief internal note" }
                }
            }
        },
        {
            "name": "schedule_create",
            "description": "Create a proactive scheduled job, heartbeat, webhook, or file_watch trigger for this bot.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "Short descriptive job name" },
                    "kind": {
                        "type": "string",
                        "enum": ["cron", "every", "at", "heartbeat", "webhook", "file_watch", "feed_watch", "calendar_watch"],
                        "description": "Schedule type: cron, every (seconds), at (one-shot time), heartbeat (seconds), webhook, file_watch (directory path), feed_watch (RSS/Atom URL; fires on new items) or calendar_watch (iCalendar URL or .ics file; reminders/briefings)"
                    },
                    "spec": { "type": "string", "description": "Cron expression, interval seconds, one-shot time (`+2h`, `+30m`, `tomorrow 09:00`, `fri 18:00`, `18:00` or ISO 8601), webhook label, directory path, feed_watch `<url> [every=30m] [mode=batch|per_item] [max=10]`, or calendar_watch `<url|/path.ics> [every=15m] [lead=60m] [mode=reminder|briefing] [window=24h]`" },
                    "prompt": { "type": "string", "description": "Task prompt delivered when the job fires (the reminder text for action `reminder`)" },
                    "target": {
                        "type": "string",
                        "enum": ["main", "thread"],
                        "description": "Where to run: 'thread' (default) or 'main'"
                    },
                    "active_hours": { "type": "string", "description": "Optional active window HH:MM-HH:MM (e.g. 08:00-22:00; evaluated in local timezone by default)" },
                    "idle_only": { "type": "boolean", "description": "Skip firing if the bot is currently running a turn" },
                    "pre_check_cmd": { "type": "string", "description": "Optional local shell command run before waking the LLM (exit 0 + empty stdout skips cleanly with 0 tokens)" },
                    "quota_policy": {
                        "type": "string",
                        "enum": ["skip_when_high", "run"],
                        "description": "Quota guardrail behavior when utilization exceeds threshold (default skip_when_high)"
                    },
                    "action": {
                        "description": "Optional routine action: 'bot_prompt' (default), 'reminder' (sends `prompt` as a fixed text, no LLM call), 'digest' (one LLM-free summary of new Inbox items), 'memory_review' (flags contradicting, low-confidence and stale memory facts), 'evolve_layer_a', or tagged JSON object (e.g. {\"kind\":\"digest\",\"summarize\":true}, {\"kind\":\"evolve_layer_b\",\"campaign_id\":\"...\"}, {\"kind\":\"playbook_queue\",\"playbook\":\"...\"})"
                    },
                    "delivery": {
                        "type": "string",
                        "enum": ["silent", "inbox_on_output", "inbox_always", "channel_push", "digest"],
                        "description": "Delivery policy for routine outputs (default inbox_on_output; digest = collect quietly for the next digest job)"
                    },
                    "deliver_to": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Optional delivery targets: inbox, ntfy, telegram[:chat_id], discord[:channel_id], slack[:channel_id], matrix[:room_id], signal[:number], email[:address]. Channel targets must be in the bridge allowlist. Default: Inbox"
                    },
                    "timezone": {
                        "type": "string",
                        "description": "Optional IANA time zone (e.g. Europe/Berlin) for cron, active_hours and at times; defaults to the host time zone"
                    },
                    "use_local_tz": {
                        "type": "boolean",
                        "description": "Evaluate cron expressions and active_hours in the host local timezone (default true)"
                    }
                },
                "required": ["name", "kind", "spec", "prompt"]
            }
        },
        {
            "name": "schedule_list",
            "description": "List scheduled jobs, heartbeats, and webhooks configured for this bot (or all bots).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "all_bots": { "type": "boolean", "description": "List jobs across all bots instead of only this bot (default false; only honored when the operator set `allow_cross_bot_history = true`)" }
                }
            }
        },
        {
            "name": "schedule_delete",
            "description": "Delete a scheduled job by UUID.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "job_id": { "type": "string", "description": "UUID of the job to delete" }
                },
                "required": ["job_id"]
            }
        },
        {
            "name": "user_core_propose",
            "description": "Propose a concise, durable addition to shared/USER.md. With `auto_confirm_memory` (default on) the addition is appended right away and recorded in the Inbox; with it off, the proposal waits in the Inbox for operator approval. Disabled during untrusted turns.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "proposed_text": { "type": "string", "description": "Concise markdown bullet or fact to append to shared/USER.md" },
                    "reason": { "type": "string", "description": "Why this preference or context is stable and useful across bots" }
                },
                "required": ["proposed_text", "reason"]
            }
        },
        {
            "name": "knowledge_search",
            "description": "Search curated shared Markdown documents under shared/KNOWLEDGE/ and, when configured, the operator's read-only notes vault (`vault:<path>` names). Returns verbatim line-context snippets.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Case-insensitive search query" }
                },
                "required": ["query"]
            }
        },
        {
            "name": "knowledge_read",
            "description": "Read the full text of one knowledge document: a shared/KNOWLEDGE name or a read-only vault note (`vault:Folder/Note.md`, as returned by knowledge_search or knowledge_list).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "Document name, e.g. `deploy-playbook` or `vault:Projects/Plan.md`" }
                },
                "required": ["name"]
            }
        },
        {
            "name": "knowledge_list",
            "description": "List knowledge document names (shared/KNOWLEDGE docs and read-only vault notes). Optional `folder` narrows vault notes to one folder prefix.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "folder": { "type": "string", "description": "Vault folder prefix, e.g. `Projects/`" }
                }
            }
        },
        {
            "name": "remote_bot_message",
            "description": "Send an asynchronous message or task to a bot running on a registered remote Hespa peer host over Tailscale.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "host_name": { "type": "string", "description": "Registered remote host name or Tailscale MagicDNS name" },
                    "bot_name": { "type": "string", "description": "Target bot name on the remote host" },
                    "message": { "type": "string", "description": "Message or task to deliver to the remote bot's Main chat" }
                },
                "required": ["host_name", "bot_name", "message"]
            }
        },
        {
            "name": "memory_remember",
            "description": "Proactively save a durable long-term memory fact as a concise (subject, predicate, object) triple whenever the user states preferences, personal facts, workflow conventions, architectural or project decisions, or corrections (never store transient chatter or secrets). Supersedes contradicting active facts with bi-temporal provenance for single-valued predicates; multi-valued ones (likes, knows, uses, member_of, ...) accumulate. Blocked during untrusted webhook turns.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "subject": { "type": "string", "description": "Entity or topic the fact is about (e.g. user, project, service name)" },
                    "predicate": { "type": "string", "description": "Attribute or relationship name (e.g. prefers_language, workflow_convention, architecture_decision)" },
                    "object": { "type": "string", "description": "Concise durable value or target entity" },
                    "cardinality": { "type": "string", "enum": ["one", "many"], "description": "Optional: `one` = new object replaces the current one, `many` = objects accumulate. Persisted for the predicate; omit to use the stored/default rule" },
                    "confidence": { "type": "number", "description": "Optional confidence/salience weight in 0.0..=1.0 (default 0.5)" },
                    "valid_from": { "type": "string", "description": "Optional RFC3339 world-validity start timestamp (defaults to now)" }
                },
                "required": ["subject", "predicate", "object"]
            }
        },
        {
            "name": "memory_recall",
            "description": "Search long-term cognitive memory (BM25 + ACT-R power-law activation + 1-hop entity spreading) for user preferences, personal facts, project conventions, architectural decisions, or prior context not already shown in the startup memory snapshot.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Natural-language or keyword recall query" },
                    "as_of": { "type": "string", "description": "Optional RFC3339 point-in-time timestamp for bi-temporal time-travel recall" },
                    "limit": { "type": "integer", "description": "Maximum facts to return (default 10, max 50)" }
                },
                "required": ["query"]
            }
        },
        {
            "name": "memory_invalidate",
            "description": "Non-destructively invalidate an outdated or incorrect memory fact by UUID while preserving its historical timeline.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "fact_id": { "type": "string", "description": "UUID of the memory fact to invalidate" },
                    "reason": { "type": "string", "description": "Optional brief reason for invalidation" }
                },
                "required": ["fact_id"]
            }
        },
        {
            "name": "memory_history",
            "description": "Inspect the full bi-temporal evolution timeline (active and superseded/invalidated facts) for a subject and optional predicate.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "subject": { "type": "string", "description": "Subject entity to inspect" },
                    "predicate": { "type": "string", "description": "Optional predicate filter" }
                },
                "required": ["subject"]
            }
        }
    ])
}

fn workflow_tool_definitions() -> Value {
    json!([
        {
            "name": "kanban_list",
            "description": "List tasks on a Hespa multi-agent Kanban board.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "board": { "type": "string", "description": "Optional board name (default: all boards)" }
                }
            }
        },
        {
            "name": "kanban_show",
            "description": "Inspect a Kanban task by UUID including description, dependencies, artifacts, and comments.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "task_id": { "type": "string", "description": "UUID of the Kanban task" }
                },
                "required": ["task_id"]
            }
        },
        {
            "name": "kanban_create",
            "description": "Create a new Kanban task card (optionally assigned to a bot with dependencies and quality gate).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "title": { "type": "string", "description": "Short task title" },
                    "body": { "type": "string", "description": "Detailed task instructions" },
                    "board": { "type": "string", "description": "Optional board name (defaults to 'default')" },
                    "bot_name": { "type": "string", "description": "Optional assignee bot name" },
                    "reviewer_bot_name": { "type": "string", "description": "Optional cross-engine reviewer bot name (automatically reviews the worktree diff after gates pass)" },
                    "worktree": { "type": "boolean", "description": "Run in an isolated Git worktree (default false)" },
                    "parent_ids": { "type": "array", "items": { "type": "string" }, "description": "Optional parent task UUIDs that must be Done first" },
                    "goal_mode": { "type": "boolean", "description": "Attach autonomous Goal mode to this task" },
                    "quality_gate_cmd": { "type": "string", "description": "Optional shell command that must exit 0 before completion" }
                },
                "required": ["title"]
            }
        },
        {
            "name": "kanban_create_batch",
            "description": "Create a whole Kanban DAG atomically (all tasks or none). Tasks reference each other by `key` in `depends_on` (or existing task UUIDs). The tasks wait as a plan for the operator's approval unless the board auto-approves plans. Prefer this over repeated `kanban_create` calls when planning an epic.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "board": { "type": "string", "description": "Board (epic) name; defaults to 'default'" },
                    "tasks": {
                        "type": "array",
                        "description": "Tasks in any order (at most 50)",
                        "items": {
                            "type": "object",
                            "properties": {
                                "key": { "type": "string", "description": "Short unique key used in `depends_on` (e.g. \"api\")" },
                                "title": { "type": "string", "description": "Short task title" },
                                "body": { "type": "string", "description": "Detailed task instructions" },
                                "depends_on": { "type": "array", "items": { "type": "string" }, "description": "Keys of tasks in this batch (or UUIDs of existing tasks) that must finish first; the task starts on their branches" },
                                "bot_name": { "type": "string", "description": "Assignee bot name" },
                                "reviewer_bot_name": { "type": "string", "description": "Cross-engine reviewer bot name" },
                                "worktree": { "type": "boolean", "description": "Run in an isolated Git worktree" },
                                "goal_mode": { "type": "boolean", "description": "Attach autonomous Goal mode" },
                                "quality_gate_cmd": { "type": "string", "description": "Shell command that must exit 0 before completion" }
                            },
                            "required": ["key", "title"]
                        }
                    }
                },
                "required": ["tasks"]
            }
        },
        {
            "name": "kanban_comment",
            "description": "Post a progress comment on a Kanban task.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "task_id": { "type": "string", "description": "UUID of the Kanban task" },
                    "body": { "type": "string", "description": "Comment text" }
                },
                "required": ["task_id", "body"]
            }
        },
        {
            "name": "kanban_complete",
            "description": "Mark a Kanban task Done with an optional summary and artifact paths. Tasks with a reviewer can only be completed by the reviewer while in review; tasks with quality gates are finished by the coder via `goal_complete`.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "task_id": { "type": "string", "description": "UUID of the Kanban task" },
                    "summary": { "type": "string", "description": "Optional completion summary" },
                    "artifacts": { "type": "array", "items": { "type": "string" }, "description": "Optional list of produced file paths or URLs" }
                },
                "required": ["task_id"]
            }
        },
        {
            "name": "kanban_block",
            "description": "Mark a Kanban task Blocked with a clear reason.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "task_id": { "type": "string", "description": "UUID of the Kanban task" },
                    "reason": { "type": "string", "description": "Why the task is blocked" }
                },
                "required": ["task_id", "reason"]
            }
        },
        {
            "name": "kanban_request_review",
            "description": "Move a Kanban task to Review with a concise summary for human or peer verification.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "task_id": { "type": "string", "description": "UUID of the Kanban task" },
                    "summary": { "type": "string", "description": "Summary of what is ready for review" }
                },
                "required": ["task_id", "summary"]
            }
        },
        {
            "name": "kanban_review_verdict",
            "description": "Reviewer only: record your verdict on a Kanban task in Review. `approve` ships it (pull request + CI when the repo uses `ship = \"pr\"`) or marks it Done; `changes` sends your findings back to the coder's worktree session, which fixes them, re-runs the quality gates and returns for re-review.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "task_id": { "type": "string", "description": "UUID of the Kanban task" },
                    "verdict": { "type": "string", "enum": ["approve", "changes"], "description": "approve = ready to ship; changes = findings must be fixed" },
                    "findings": { "type": "array", "items": { "type": "string" }, "description": "Concrete findings with file/line references (required for `changes`)" },
                    "summary": { "type": "string", "description": "Optional short summary of the review" }
                },
                "required": ["task_id", "verdict"]
            }
        },
        {
            "name": "goal_status",
            "description": "Inspect the current session's active Goal, turn budget, subgoals, and quality gates.",
            "inputSchema": {
                "type": "object",
                "properties": {}
            }
        },
        {
            "name": "goal_complete",
            "description": "Verify all shell quality gates for the current session's Goal and mark it Achieved. Refuses completion if any quality gate fails.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "summary": { "type": "string", "description": "Concise completion summary" }
                }
            }
        },
        {
            "name": "playbook_list",
            "description": "List available Hespa domain Playbooks with observation counts, guides, and top tags.",
            "inputSchema": {
                "type": "object",
                "properties": {}
            }
        },
        {
            "name": "playbook_search",
            "description": "Chapter-level SQLite FTS5 BM25 search across a Hespa Playbook (returns verified workflows, parameters, code recipes, and anti-patterns).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "playbook": { "type": "string", "description": "Playbook slug (e.g. 'rust', 'postgres', 'unity')" },
                    "query": { "type": "string", "description": "Technical search query" },
                    "context": { "type": "boolean", "description": "Return full matching chapter bodies (default true)" },
                    "limit": { "type": "integer", "description": "Max hits (default 5, max 15)" }
                },
                "required": ["playbook", "query"]
            }
        },
        {
            "name": "playbook_read",
            "description": "Read PLAYBOOK.md, an emergent guide (guides/<topic>.md), or an observation (observations/<slug>.md) from a Playbook.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "playbook": { "type": "string", "description": "Playbook slug" },
                    "path": { "type": "string", "description": "Relative path (default: 'PLAYBOOK.md')" }
                },
                "required": ["playbook"]
            }
        },
        {
            "name": "playbook_contribute",
            "description": "Self-learning: persist a verified craft lesson, bug root-cause, recipe, or anti-pattern learned during a session into a Playbook.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "playbook": { "type": "string", "description": "Target Playbook slug (auto-created if missing)" },
                    "title": { "type": "string", "description": "Concise title of the lesson or recipe" },
                    "body": { "type": "string", "description": "Concrete Markdown craft notes (steps, cause->effect, recipes, anti-patterns)" },
                    "tags": { "type": "array", "items": { "type": "string" }, "description": "Optional kebab-case topic tags" },
                    "stack": { "type": "array", "items": { "type": "string" }, "description": "Optional tools/framework versions" },
                    "skill_level": { "type": "string", "description": "beginner | intermediate | advanced" }
                },
                "required": ["playbook", "title", "body"]
            }
        },
        {
            "name": "playbook_queue_add",
            "description": "Append one or more URLs (articles, videos, PDFs, podcasts, GitHub) or file paths to a Playbook's ingest queue.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "playbook": { "type": "string", "description": "Target Playbook slug" },
                    "targets": { "type": "array", "items": { "type": "string" }, "description": "URLs or file paths to queue" }
                },
                "required": ["playbook", "targets"]
            }
        }
    ])
}

fn v04_tool_definitions() -> Vec<Value> {
    vec![
        json!({
            "name": "skill_propose",
            "description": "Propose a reusable portable SKILL.md for the Hespa Library. With `auto_confirm_evolution` (default on) the skill is activated for this bot right away and recorded in the Inbox; with it off, it is stored archived until the operator approves it.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "Short unique skill name (e.g. 'rust-error-audit')" },
                    "description": { "type": "string", "description": "One-sentence summary of what the skill teaches" },
                    "content": { "type": "string", "description": "Full SKILL.md markdown (optionally with YAML frontmatter requires.bins/env/os)" }
                },
                "required": ["name", "content"]
            }
        }),
        json!({
            "name": "job_scratch_read",
            "description": "Read the private persistent 64 KiB scratchpad for one of this bot's scheduled jobs.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "job_id": { "type": "string", "description": "UUID of the scheduled job" }
                },
                "required": ["job_id"]
            }
        }),
        json!({
            "name": "job_scratch_write",
            "description": "Write or update the private persistent scratchpad (max 64 KiB) for one of this bot's scheduled jobs so state persists across Cron/Heartbeat ticks.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "job_id": { "type": "string", "description": "UUID of the scheduled job" },
                    "scratch": { "type": "string", "description": "Scratchpad text to persist (max 65536 bytes)" }
                },
                "required": ["job_id", "scratch"]
            }
        }),
        json!({
            "name": "evolution_status",
            "description": "Inspect Hespa's Layer-A (ACE/GEPA/Memento) & Layer-B (DGM/HGM/SICA) evolution summary, open friction episodes, and active/pending candidates for this bot.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "all_bots": { "type": "boolean", "description": "Include candidates and episodes across all bots (default false; only honored when the operator set `allow_cross_bot_history = true`)" }
                }
            }
        }),
        json!({
            "name": "evolution_propose",
            "description": "Propose an atomic Layer-A evolution candidate (`skill`, `context_delta`, or `memory_fact`) grounded in observed session friction. Stored as a pending Candidate awaiting human review/promotion; never auto-activates. Blocked during untrusted webhook turns.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "artifact_kind": {
                        "type": "string",
                        "enum": ["skill", "context_delta", "memory_fact"],
                        "description": "Kind of atomic artifact to propose"
                    },
                    "title": { "type": "string", "description": "Short descriptive title" },
                    "content": { "type": "string", "description": "Skill markdown, incremental ACE rule delta, or `subject | predicate | object` triple" },
                    "hypothesis": { "type": "string", "description": "Falsifiable hypothesis explaining how this prevents observed friction" },
                    "evidence_summary": { "type": "string", "description": "Optional summary of concrete trace evidence motivating this proposal" }
                },
                "required": ["artifact_kind", "title", "content", "hypothesis"]
            }
        }),
        json!({
            "name": "evolution_archive_list",
            "description": "List Layer-B DGM/HGM/SICA code evolution campaigns and their archived Git-worktree variants (scores, durations, Pareto frontier, HGM cmp_score).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "campaign_id": { "type": "string", "description": "Optional UUID to filter to a single campaign" }
                }
            }
        }),
    ]
}

/// Tools a session may call while it carries the untrusted taint (it has ingested
/// webhook / GitHub content). This is an allowlist: any tool not listed here, including
/// every tool added in the future, is denied by default. Everything allowed is either
/// read-only, scoped to the caller's own task, or gated by shell quality gates.
/// `thread_open` is allowed because the child thread inherits the taint.
const UNTRUSTED_ALLOWED_TOOLS: &[&str] = &[
    "thread_open",
    "thread_done",
    "nothing_to_do",
    "history_search",
    "knowledge_search",
    "knowledge_read",
    "knowledge_list",
    "memory_recall",
    "memory_history",
    "bot_list",
    "schedule_list",
    "kanban_list",
    "kanban_show",
    "kanban_comment",
    "kanban_block",
    "kanban_request_review",
    "kanban_review_verdict",
    "goal_status",
    "goal_complete",
    "playbook_list",
    "playbook_search",
    "playbook_read",
    "job_scratch_read",
    "evolution_status",
    "evolution_archive_list",
];

fn untrusted_tool_allowed(tool_name: &str) -> bool {
    UNTRUSTED_ALLOWED_TOOLS.contains(&tool_name)
}

const CROSS_BOT_DISABLED_NOTE: &str = "Note: cross-bot access is disabled (`allow_cross_bot_history = false`); showing only this bot.\n";

/// Resolves the bot scope for read tools that accept `all_bots`.
///
/// Cross-bot reads (`history_search`, `schedule_list`, `evolution_status`) are an
/// operator opt-in (`allow_cross_bot_history = true`) and never available to tainted
/// sessions. Returns the scope (`None` = all bots) and a note to prepend when an
/// `all_bots` request was narrowed to the calling bot.
fn cross_bot_scope(
    manager: &SessionManager,
    ctx: &McpSessionContext,
    args: &Value,
    untrusted: bool,
) -> (Option<Uuid>, &'static str) {
    let all_bots = args
        .get("all_bots")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if !all_bots {
        return (Some(ctx.bot_id), "");
    }
    if !untrusted && manager.allow_cross_bot_history() {
        (None, "")
    } else {
        (Some(ctx.bot_id), CROSS_BOT_DISABLED_NOTE)
    }
}

async fn execute_tool(
    manager: &Arc<SessionManager>,
    ctx: &McpSessionContext,
    tool_name: &str,
    args: &Value,
) -> Result<String, String> {
    let untrusted = manager.is_session_untrusted(ctx.session_id).await;
    if untrusted && !untrusted_tool_allowed(tool_name) {
        return Err(format!(
            "Blocked: `{tool_name}` is disabled during untrusted webhook turns. This session has \
             ingested external (webhook/GitHub) content, so privileged Hespa tools stay disabled \
             for its lifetime; ask the operator to continue in a fresh thread."
        ));
    }

    match tool_name {
        "thread_open" => {
            let title = req_str(args, "title")?;
            let task = req_str(args, "task")?;
            let use_worktree = args
                .get("worktree")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            // A thread opened from tainted context inherits the taint: otherwise an
            // injected payload could launder itself into a fully trusted turn. The taint is
            // applied at creation so `.hespa.toml` `worktree_setup` is already refused.
            let parent_untrusted = manager.is_session_untrusted(ctx.session_id).await;
            let thread = manager
                .create_thread_with_worktree(
                    ctx.bot_id,
                    title,
                    use_worktree,
                    parent_untrusted
                        .then_some(crate::manager::TaintSource::Inherit(ctx.session_id)),
                )
                .await
                .map_err(|e| e.to_string())?;
            let prompt = format!(
                "[Thread `{title}` opened from Main]\n\n{task}\n\nWhen finished, call the `thread_done` MCP tool with a concise summary."
            );
            manager
                .send_message(thread.id, Uuid::new_v4(), prompt, InboxMode::Queue)
                .await
                .map_err(|e| e.to_string())?;
            if let Some(ref wt) = thread.worktree_path {
                Ok(format!(
                    "Opened thread `{}` (id={}, worktree={}) and dispatched task asynchronously.",
                    thread.title, thread.id, wt
                ))
            } else {
                Ok(format!(
                    "Opened thread `{}` (id={}) and dispatched task asynchronously.",
                    thread.title, thread.id
                ))
            }
        }
        "thread_done" => {
            let summary = req_str(args, "summary")?;
            let session = manager
                .get_session(ctx.session_id)
                .map_err(|e| e.to_string())?;
            let _ = manager.set_session_status(ctx.session_id, SessionStatus::Done);

            let full_summary = if let Some(ref wt) = session.worktree_path {
                let diff = crate::worktree::worktree_diff_summary(Path::new(wt)).await;
                format!("{summary}\n\n[Worktree `{wt}` diff summary]\n{diff}")
            } else {
                summary.to_owned()
            };

            if let Some(parent_id) = session.parent_id {
                let notice = format!("[Thread `{}` finished]\n{full_summary}", session.title);
                manager
                    .record_system_notice(parent_id, ctx.bot_id, notice)
                    .map_err(|e| e.to_string())?;
            }
            let job_run = manager
                .on_active_job_run_thread_done(ctx.session_id, &full_summary)
                .await;
            if let Some((job_id, job_name, delivery)) = job_run {
                manager.deliver_job_run_output(
                    &crate::manager::JobOutputCtx {
                        job_id,
                        bot_id: ctx.bot_id,
                        session_id: Some(ctx.session_id),
                        job_name: &job_name,
                        delivery,
                        untrusted: false,
                    },
                    JobRunOutcome::Succeeded,
                    &full_summary,
                );
            } else {
                let _ = manager.add_postfach(
                    ctx.bot_id,
                    Some(ctx.session_id),
                    &session.title,
                    &full_summary,
                );
            }
            Ok(format!(
                "Thread `{}` marked done, summary delivered to Main chat and Inbox.",
                session.title
            ))
        }
        "bot_message" => {
            let target_name = req_str(args, "bot_name")?;
            let message = req_str(args, "message")?;

            let bots = manager.list_bots().map_err(|e| e.to_string())?;
            let Some(target) = bots.iter().find(|b| b.name == target_name).or_else(|| {
                bots.iter()
                    .find(|b| b.name.eq_ignore_ascii_case(target_name))
            }) else {
                return Err(format!("Target bot `{target_name}` not found"));
            };
            let sessions = manager
                .list_sessions(target.id)
                .map_err(|e| e.to_string())?;
            let Some(main) = sessions.iter().find(|s| s.kind == SessionKind::Main) else {
                return Err(format!("Target bot `{target_name}` has no Main session"));
            };

            let remaining = manager
                .mcp_registry()
                .consume_wake_budget(ctx.bot_id)
                .await?;

            let sender_name = manager
                .get_bot(ctx.bot_id)
                .map(|b| b.name)
                .unwrap_or_else(|_| "unknown".to_owned());

            let envelope = format!("[Message from bot `{sender_name}`]\n{message}");
            manager
                .send_message(main.id, Uuid::new_v4(), envelope, InboxMode::Queue)
                .await
                .map_err(|e| e.to_string())?;

            Ok(format!(
                "Delivered asynchronous message to `{}` (remaining wakeup budget: {remaining}/{BOT_MESSAGE_BUDGET}).",
                target.name
            ))
        }
        "history_search" => {
            let query = req_str(args, "query")?;
            let limit = args
                .get("limit")
                .and_then(Value::as_u64)
                .and_then(|n| u32::try_from(n).ok())
                .unwrap_or(10)
                .min(50);
            let (scope, scope_note) = cross_bot_scope(manager, ctx, args, untrusted);
            let hits = manager
                .search_history(query, scope, limit)
                .map_err(|e| e.to_string())?;
            if hits.is_empty() {
                return Ok(format!("{scope_note}No matching history events found."));
            }
            let formatted = hits
                .into_iter()
                .map(|h| {
                    let sid = h.session_id.to_string();
                    let short_sid = sid.get(..8).unwrap_or(&sid);
                    format!(
                        "- [{} | session {} #{}] {}",
                        h.ts.format("%Y-%m-%d %H:%M UTC"),
                        short_sid,
                        h.seq,
                        h.snippet
                    )
                })
                .collect::<Vec<_>>()
                .join("\n");
            Ok(format!("{scope_note}{formatted}"))
        }
        "bot_list" => {
            let bots = manager.list_bots().map_err(|e| e.to_string())?;
            if bots.is_empty() {
                return Ok("No bots configured.".to_owned());
            }
            let lines = bots
                .into_iter()
                .map(|b| {
                    format!(
                        "- {} (model={}, workspace={})",
                        b.name,
                        b.model.as_deref().unwrap_or("default"),
                        b.workspace_path
                    )
                })
                .collect::<Vec<_>>()
                .join("\n");
            Ok(lines)
        }
        "bot_create" => {
            let name = req_str(args, "name")?;
            let workspace_path = req_str(args, "workspace_path")?;
            let persona = args
                .get("persona")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let engine = args
                .get("engine")
                .and_then(Value::as_str)
                .map(EngineKind::parse_str)
                .unwrap_or(EngineKind::ClaudeCode);
            // Bots may only pick a built-in ACP preset, never an arbitrary command line.
            let acp = args
                .get("acp_preset")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|p| !p.is_empty())
                .map(hespa_proto::AcpAgentConfig::from_preset);
            if engine == EngineKind::Acp && acp.is_none() {
                return Err("engine `acp` requires `acp_preset`".to_owned());
            }
            let caller = manager.get_bot(ctx.bot_id).map_err(|e| e.to_string())?;
            let permissions = caller.permissions;
            // Fail closed: a sandboxed bot must never be able to mint an unsandboxed one.
            let caller_sandbox = manager
                .list_bot_sandboxes()
                .map_err(|e| format!("cannot read caller sandbox config: {e}"))?
                .into_iter()
                .find(|s| s.bot_id == ctx.bot_id)
                .ok_or_else(|| "cannot read caller sandbox config".to_owned())?;
            if caller_sandbox.mode != SandboxMode::Off {
                check_sandboxed_child_workspace(&caller.workspace_path, workspace_path)?;
            }
            let (bot, main) = manager
                .create_bot(&CreateBotSpec {
                    acp: acp.filter(|_| engine == EngineKind::Acp),
                    name: name.to_owned(),
                    engine,
                    workspace_path: workspace_path.to_owned(),
                    persona,
                    model: None,
                    effort: ReasoningEffort::Default,
                    auth_mode: AuthMode::Subscription,
                    permissions,
                })
                .map_err(|e| e.to_string())?;
            if caller_sandbox.mode != SandboxMode::Off
                && let Err(err) = manager
                    .set_bot_sandbox(
                        bot.id,
                        caller_sandbox.mode,
                        caller_sandbox.image.as_deref(),
                        caller_sandbox.network_none,
                    )
                    .await
            {
                let _ = manager.delete_bot(bot.id).await;
                return Err(format!(
                    "refusing to create an unsandboxed bot from a sandboxed caller: {err}"
                ));
            }
            let sandbox_note = if caller_sandbox.mode == SandboxMode::Off {
                String::new()
            } else {
                format!(", sandbox={} (inherited)", caller_sandbox.mode.as_str())
            };
            Ok(format!(
                "Created bot `{}` (id={}, main_session={}{sandbox_note})",
                bot.name, bot.id, main.id
            ))
        }
        "nothing_to_do" => {
            let reason = args
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or("nothing to report");
            let _ = manager.record_event_quiet(
                ctx.session_id,
                ctx.bot_id,
                EventPayload::SystemNotice {
                    message: format!("silent check: {reason}"),
                },
            );
            manager
                .mark_active_job_run_nothing_to_do(ctx.session_id, reason)
                .await;
            Ok("Acknowledged silent check.".to_owned())
        }
        "schedule_create" => {
            let name = req_str(args, "name")?;
            let kind_str = req_str(args, "kind")?;
            let kind = match kind_str {
                "cron" => JobKind::Cron,
                "every" => JobKind::Every,
                "at" => JobKind::At,
                "heartbeat" => JobKind::Heartbeat,
                "webhook" => JobKind::Webhook,
                "file_watch" => JobKind::FileWatch,
                "feed_watch" => JobKind::FeedWatch,
                "calendar_watch" => JobKind::CalendarWatch,
                other => {
                    return Err(format!(
                        "invalid job kind `{other}`; expected cron, every, at, heartbeat, webhook, file_watch, feed_watch, or calendar_watch"
                    ));
                }
            };
            let spec = req_str(args, "spec")?;
            let action = parse_mcp_job_action(args.get("action"))?;
            let prompt = if matches!(action, JobAction::BotPrompt | JobAction::Reminder) {
                req_str(args, "prompt")?.to_owned()
            } else {
                args.get("prompt")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned()
            };
            let target = match args.get("target").and_then(Value::as_str) {
                Some("main") => JobTarget::Main,
                Some("thread") | None => JobTarget::Thread,
                Some(other) => {
                    return Err(format!(
                        "invalid target `{other}`; expected `main` or `thread`"
                    ));
                }
            };
            let active_hours = args
                .get("active_hours")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let idle_only = args
                .get("idle_only")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let pre_check_cmd = args
                .get("pre_check_cmd")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let quota_policy = args
                .get("quota_policy")
                .and_then(Value::as_str)
                .map(QuotaPolicy::parse_str)
                .unwrap_or(QuotaPolicy::SkipWhenHigh);
            let delivery = args
                .get("delivery")
                .and_then(Value::as_str)
                .map(JobDelivery::parse_str)
                .unwrap_or_default();
            let use_local_tz = args
                .get("use_local_tz")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let deliver_to = parse_mcp_deliver_to(args.get("deliver_to"))?;
            let timezone = args
                .get("timezone")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);

            let job = manager
                .create_job_from_agent(
                    &CreateJobSpec {
                        bot_id: ctx.bot_id,
                        name: name.to_owned(),
                        kind,
                        spec: spec.to_owned(),
                        prompt,
                        target,
                        active_hours,
                        idle_only,
                        pre_check_cmd,
                        quota_policy,
                        action,
                        delivery,
                        use_local_tz,
                        timezone,
                        deliver_to,
                    },
                    ctx.session_id,
                )
                .map_err(|e| e.to_string())?;

            let next_desc = job
                .next_run_at
                .map(|t| t.to_rfc3339())
                .unwrap_or_else(|| "on-trigger".to_owned());
            Ok(format!(
                "Created {} job `{}` (id={}, next_run={next_desc}).",
                job.kind.as_str(),
                job.name,
                job.id
            ))
        }
        "schedule_list" => {
            let (scope, scope_note) = cross_bot_scope(manager, ctx, args, untrusted);
            let jobs = manager.list_jobs(scope).map_err(|e| e.to_string())?;
            if jobs.is_empty() {
                return Ok(format!("{scope_note}No scheduled jobs configured."));
            }
            let lines = jobs
                .into_iter()
                .map(|j| {
                    let state = if j.enabled { "enabled" } else { "paused" };
                    let next = j
                        .next_run_at
                        .map(|t| t.format("%Y-%m-%d %H:%M UTC").to_string())
                        .unwrap_or_else(|| "none".to_owned());
                    let to = if j.deliver_to.is_empty() {
                        String::new()
                    } else {
                        format!(" | to={}", hespa_proto::DeliveryTarget::join(&j.deliver_to))
                    };
                    format!(
                        "- {} [{}] ({}: `{}` | {} | {} | next={}{to})",
                        j.name,
                        j.id,
                        j.kind.as_str(),
                        j.spec,
                        j.action.kind_str(),
                        state,
                        next
                    )
                })
                .collect::<Vec<_>>()
                .join("\n");
            Ok(format!("{scope_note}{lines}"))
        }
        "schedule_delete" => {
            let job_id_str = req_str(args, "job_id")?;
            let job_id = Uuid::parse_str(job_id_str)
                .map_err(|_| format!("invalid UUID for `job_id`: `{job_id_str}`"))?;
            let job = manager.get_job(job_id).map_err(|e| e.to_string())?;
            if job.bot_id != ctx.bot_id {
                return Err(
                    "Forbidden: cannot delete a scheduled job owned by another bot.".to_owned(),
                );
            }
            manager.delete_job(job_id).map_err(|e| e.to_string())?;
            Ok(format!("Deleted job `{job_id}`."))
        }
        "user_core_propose" => {
            if manager.is_session_untrusted(ctx.session_id).await {
                return Err(
                    "Blocked: `user_core_propose` is disabled during untrusted webhook turns."
                        .to_owned(),
                );
            }
            let proposed_text = req_str(args, "proposed_text")?;
            let reason = req_str(args, "reason")?;
            let proposal = manager
                .create_proposal(ctx.bot_id, Some(ctx.session_id), proposed_text, reason)
                .map_err(|e| e.to_string())?;
            if manager.auto_confirm_memory() {
                match manager.resolve_proposal(proposal.id, true) {
                    Ok(approved) => {
                        return Ok(format!(
                            "Auto-approved shared/USER.md proposal (id={}) and appended to shared/USER.md.",
                            approved.id
                        ));
                    }
                    Err(err) => {
                        warn!(
                            proposal_id = %proposal.id,
                            error = %err,
                            "auto-confirm for user_core_propose failed; leaving proposal pending"
                        );
                    }
                }
            }
            Ok(format!(
                "Submitted shared/USER.md proposal (id={}). It awaits explicit user approval before modifying USER.md.",
                proposal.id
            ))
        }
        "knowledge_search" => {
            let query = req_str(args, "query")?;
            let untrusted = manager.is_session_untrusted(ctx.session_id).await;
            let hits = manager
                .search_knowledge_for(query, untrusted)
                .map_err(|e| e.to_string())?;
            if hits.is_empty() {
                return Ok("No matching knowledge documents found.".to_owned());
            }
            let formatted = hits
                .into_iter()
                .map(|h| {
                    if h.source.is_shared() {
                        format!("- [{}.md] {}", h.name, h.snippet)
                    } else {
                        format!("- [{}] {}", h.name, h.snippet)
                    }
                })
                .collect::<Vec<_>>()
                .join("\n");
            Ok(formatted)
        }
        "knowledge_read" => {
            let name = req_str(args, "name")?;
            let untrusted = manager.is_session_untrusted(ctx.session_id).await;
            let doc = manager
                .read_knowledge_for(name, untrusted)
                .map_err(|e| e.to_string())?;
            Ok(format!("# {}\n\n{}", doc.name, doc.content))
        }
        "knowledge_list" => {
            let folder = args
                .get("folder")
                .and_then(Value::as_str)
                .map(|f| f.trim().trim_start_matches('/'))
                .unwrap_or("");
            const MAX_NAMES: usize = 300;
            let untrusted = manager.is_session_untrusted(ctx.session_id).await;
            let docs = manager
                .list_knowledge_for(untrusted)
                .map_err(|e| e.to_string())?;
            let names: Vec<String> = docs
                .into_iter()
                .filter(|d| {
                    folder.is_empty()
                        || d.name
                            .strip_prefix(hespa_proto::KNOWLEDGE_VAULT_PREFIX)
                            .is_some_and(|rel| rel.starts_with(folder))
                })
                .map(|d| d.name)
                .collect();
            if names.is_empty() {
                return Ok("No knowledge documents found.".to_owned());
            }
            let total = names.len();
            let mut out = names
                .into_iter()
                .take(MAX_NAMES)
                .map(|n| format!("- {n}"))
                .collect::<Vec<_>>()
                .join("\n");
            if total > MAX_NAMES {
                out.push_str(&format!(
                    "\n… {} more (narrow with `folder`)",
                    total - MAX_NAMES
                ));
            }
            Ok(out)
        }
        "remote_bot_message" => {
            let host_name = req_str(args, "host_name")?;
            let bot_name = req_str(args, "bot_name")?;
            let message = req_str(args, "message")?;
            let remaining = manager
                .mcp_registry()
                .consume_wake_budget(ctx.bot_id)
                .await?;

            let sender_name = manager
                .get_bot(ctx.bot_id)
                .map(|b| b.name)
                .unwrap_or_else(|_| "unknown".to_owned());
            let envelope = format!(
                "[Remote message from bot `{sender_name}` on host `{}`]\n{message}",
                manager.host_name()
            );

            let delivery_id = manager
                .send_remote_message(host_name, bot_name, &envelope)
                .await
                .map_err(|e| e.to_string())?;

            Ok(format!(
                "Delivered asynchronous message to `{bot_name}@{host_name}` (delivery_id={delivery_id}, remaining wakeup budget: {remaining}/{BOT_MESSAGE_BUDGET})."
            ))
        }
        "memory_remember" => {
            if manager.is_session_untrusted(ctx.session_id).await {
                return Err(
                    "Blocked: `memory_remember` is disabled during untrusted webhook turns to prevent memory poisoning."
                        .to_owned(),
                );
            }
            let subject = req_str(args, "subject")?;
            let predicate = req_str(args, "predicate")?;
            let object = req_str(args, "object")?;
            let cardinality = match args
                .get("cardinality")
                .and_then(Value::as_str)
                .map(str::trim)
            {
                Some(raw) if !raw.is_empty() => {
                    Some(hespa_memory::Cardinality::parse(raw).ok_or_else(|| {
                        format!("invalid `cardinality` `{raw}` (expected one|many)")
                    })?)
                }
                _ => None,
            };

            let valid_from = match args
                .get("valid_from")
                .and_then(Value::as_str)
                .map(str::trim)
            {
                Some(ts) if !ts.is_empty() => Some(
                    DateTime::parse_from_rfc3339(ts)
                        .map(|dt| dt.with_timezone(&Utc))
                        .map_err(|err| format!("invalid RFC3339 `valid_from` `{ts}`: {err}"))?,
                ),
                _ => None,
            };

            // Auto-confirm promotes trusted session facts directly to `Confirmed`;
            // in manual mode (`auto_confirm_memory == false`), LLMs stay `Inferred`.
            let epistemic = if manager.auto_confirm_memory() {
                EpistemicState::Confirmed
            } else {
                EpistemicState::Inferred
            };
            let base_salience = match args.get("confidence") {
                Some(Value::Number(n)) => {
                    let c = n.as_f64().unwrap_or(0.5).clamp(0.0, 1.0);
                    Some((c - 0.5) * 2.0)
                }
                _ => None,
            };

            let source_seq = manager.get_session(ctx.session_id).ok().map(|s| s.last_seq);
            let spec = RememberFactSpec {
                bot_id: Some(ctx.bot_id),
                subject: subject.to_owned(),
                predicate: predicate.to_owned(),
                object: object.to_owned(),
                valid_from,
                source_session_id: Some(ctx.session_id),
                source_seq,
                epistemic,
                base_salience,
            };

            let outcome = manager
                .remember_memory_with_cardinality(&spec, cardinality)
                .map_err(|e| e.to_string())?;

            if outcome.deduplicated {
                Ok(format!(
                    "Reinforced existing memory fact id={} (`{}` `{}` `{}` | epistemic={}, access_count={}).",
                    outcome.fact.id,
                    outcome.fact.subject,
                    outcome.fact.predicate,
                    outcome.fact.object,
                    outcome.fact.epistemic.as_str(),
                    outcome.fact.access_count,
                ))
            } else if outcome.superseded_ids.is_empty() {
                Ok(format!(
                    "Remembered fact id={} (`{}` `{}` `{}` | epistemic={}, cardinality={}, valid_from={}).",
                    outcome.fact.id,
                    outcome.fact.subject,
                    outcome.fact.predicate,
                    outcome.fact.object,
                    outcome.fact.epistemic.as_str(),
                    outcome.cardinality.as_str(),
                    outcome.fact.valid_from.to_rfc3339(),
                ))
            } else {
                let superseded_list = outcome
                    .superseded_ids
                    .iter()
                    .map(Uuid::to_string)
                    .collect::<Vec<_>>()
                    .join(", ");
                Ok(format!(
                    "Remembered fact id={} (`{}` `{}` `{}` | epistemic={}, valid_from={}). Superseded contradicting fact IDs: [{superseded_list}].",
                    outcome.fact.id,
                    outcome.fact.subject,
                    outcome.fact.predicate,
                    outcome.fact.object,
                    outcome.fact.epistemic.as_str(),
                    outcome.fact.valid_from.to_rfc3339(),
                ))
            }
        }
        "memory_recall" => {
            let query = req_str(args, "query")?;
            let as_of = match args.get("as_of").and_then(Value::as_str).map(str::trim) {
                Some(ts) if !ts.is_empty() => Some(
                    DateTime::parse_from_rfc3339(ts)
                        .map(|dt| dt.with_timezone(&Utc))
                        .map_err(|err| format!("invalid RFC3339 `as_of` `{ts}`: {err}"))?,
                ),
                _ => None,
            };
            let limit = args
                .get("limit")
                .and_then(Value::as_u64)
                .and_then(|n| u32::try_from(n).ok())
                .unwrap_or(10)
                .clamp(1, 50);

            let hits = manager
                .recall_memory_hybrid(query, Some(ctx.bot_id), as_of, limit)
                .await
                .map_err(|e| e.to_string())?;
            if hits.is_empty() {
                return Ok("No matching memory facts recalled.".to_owned());
            }

            let lines = hits
                .into_iter()
                .map(|h| {
                    let src_sid = h
                        .fact
                        .source_session_id
                        .map(|u| u.to_string())
                        .unwrap_or_else(|| "none".to_owned());
                    format!(
                        "- id={} | {} {} {} | epistemic={} | valid_from={} | activation={:.2} | hop_distance={} | source_session_id={}",
                        h.fact.id,
                        h.fact.subject,
                        h.fact.predicate,
                        h.fact.object,
                        h.fact.epistemic.as_str(),
                        h.fact.valid_from.to_rfc3339(),
                        h.activation,
                        h.hop_distance,
                        src_sid,
                    )
                })
                .collect::<Vec<_>>()
                .join("\n");
            Ok(lines)
        }
        "memory_invalidate" => {
            if manager.is_session_untrusted(ctx.session_id).await {
                return Err(
                    "Blocked: `memory_invalidate` is disabled during untrusted webhook turns."
                        .to_owned(),
                );
            }
            let fact_id_str = req_str(args, "fact_id")?;
            let fact_id = Uuid::parse_str(fact_id_str)
                .map_err(|_| format!("invalid UUID for `fact_id`: `{fact_id_str}`"))?;
            let existing_fact = manager
                .get_memory_fact(fact_id)
                .map_err(|e| e.to_string())?;
            if existing_fact.bot_id != Some(ctx.bot_id) {
                return Err(
                    "Forbidden: cannot invalidate a global or another bot's memory fact."
                        .to_owned(),
                );
            }
            let reason = args
                .get("reason")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());

            let fact = manager
                .invalidate_memory(fact_id, reason)
                .map_err(|e| e.to_string())?;
            Ok(format!(
                "Invalidated memory fact id={} (`{}` `{}` `{}` | reason={}).",
                fact.id,
                fact.subject,
                fact.predicate,
                fact.object,
                fact.invalidation_reason.as_deref().unwrap_or("invalidated"),
            ))
        }
        "memory_history" => {
            let subject = req_str(args, "subject")?;
            let predicate = args
                .get("predicate")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let facts = manager
                .memory_history(subject, predicate)
                .map_err(|e| e.to_string())?;
            if facts.is_empty() {
                return Ok(format!("No memory history found for subject `{subject}`."));
            }
            let lines = facts
                .into_iter()
                .map(|f| {
                    let status = match f.valid_until {
                        Some(until) => format!(
                            "valid_until={} reason={}",
                            until.to_rfc3339(),
                            f.invalidation_reason.as_deref().unwrap_or("superseded")
                        ),
                        None => "ACTIVE".to_owned(),
                    };
                    format!(
                        "- id={} | {} {} {} | epistemic={} | valid_from={} | {} | observed_at={}",
                        f.id,
                        f.subject,
                        f.predicate,
                        f.object,
                        f.epistemic.as_str(),
                        f.valid_from.to_rfc3339(),
                        status,
                        f.observed_at.to_rfc3339(),
                    )
                })
                .collect::<Vec<_>>()
                .join("\n");
            Ok(lines)
        }
        "kanban_list" => {
            let board = args
                .get("board")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let tasks = manager.list_kanban(board).map_err(|e| e.to_string())?;
            if tasks.is_empty() {
                return Ok("No Kanban tasks found.".to_owned());
            }
            let lines = tasks
                .into_iter()
                .map(|t| {
                    format!(
                        "- [{}] id={} | board={} | {} (retries={}/{})",
                        t.status.as_str(),
                        t.id,
                        t.board,
                        t.title,
                        t.retries,
                        t.max_retries
                    )
                })
                .collect::<Vec<_>>()
                .join("\n");
            Ok(lines)
        }
        "kanban_show" => {
            let task_id_str = req_str(args, "task_id")?;
            let task_id = Uuid::parse_str(task_id_str)
                .map_err(|_| format!("invalid UUID for `task_id`: `{task_id_str}`"))?;
            let (task, comments) = manager
                .get_kanban_task_detail(task_id)
                .map_err(|e| e.to_string())?;
            let mut out = format!(
                "Task `{}` (id={})\nBoard: {} | Status: {} | Goal mode: {}\n",
                task.title,
                task.id,
                task.board,
                task.status.as_str(),
                task.goal_mode
            );
            if let Some(ref gate) = task.quality_gate_cmd {
                out.push_str(&format!("Quality gate: `{gate}`\n"));
            }
            if !task.parent_ids.is_empty() {
                let pids = task
                    .parent_ids
                    .iter()
                    .map(Uuid::to_string)
                    .collect::<Vec<_>>()
                    .join(", ");
                out.push_str(&format!("Depends on: [{pids}]\n"));
            }
            if !task.body.trim().is_empty() {
                out.push_str(&format!("\n{}\n", task.body.trim()));
            }
            if !task.artifacts.is_empty() {
                out.push_str(&format!("\nArtifacts: {}\n", task.artifacts.join(", ")));
            }
            if !comments.is_empty() {
                out.push_str("\nComments:\n");
                for c in comments {
                    out.push_str(&format!("- {}: {}\n", c.author, c.body));
                }
            }
            Ok(out)
        }
        "kanban_create" => {
            let title = req_str(args, "title")?;
            let body = args
                .get("body")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let board = args
                .get("board")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let assignee_bot_id = match args
                .get("bot_name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(name) => {
                    let bots = manager.list_bots().map_err(|e| e.to_string())?;
                    let bot = bots
                        .iter()
                        .find(|b| b.name.eq_ignore_ascii_case(name))
                        .ok_or_else(|| format!("assignee bot `{name}` not found"))?;
                    Some(bot.id)
                }
                None => None,
            };
            let worktree = args
                .get("worktree")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let workspace_mode = if worktree {
                KanbanWorkspaceMode::Worktree
            } else {
                KanbanWorkspaceMode::BotCwd
            };
            let mut parent_ids = Vec::new();
            if let Some(arr) = args.get("parent_ids").and_then(Value::as_array) {
                for item in arr {
                    if let Some(s) = item.as_str() {
                        let pid = Uuid::parse_str(s.trim())
                            .map_err(|_| format!("invalid parent UUID `{s}`"))?;
                        parent_ids.push(pid);
                    }
                }
            }
            let goal_mode = args
                .get("goal_mode")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let quality_gate_cmd = args
                .get("quality_gate_cmd")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);

            let reviewer_bot_id = match args
                .get("reviewer_bot_name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(name) => {
                    let bots = manager.list_bots().map_err(|e| e.to_string())?;
                    bots.iter()
                        .find(|b| b.name.eq_ignore_ascii_case(name))
                        .map(|b| b.id)
                }
                None => None,
            };

            let task = manager
                .create_kanban_task_from_agent(
                    &crate::db::CreateKanbanSpec {
                        board,
                        title: title.to_owned(),
                        body,
                        assignee_bot_id,
                        reviewer_bot_id,
                        workspace_mode,
                        parent_ids,
                        goal_mode,
                        quality_gate_cmd,
                        quality_gate_from_agent: true,
                    },
                    ctx.session_id,
                )
                .map_err(|e| e.to_string())?;
            Ok(format!(
                "Created Kanban task `{}` (id={}, board={}, status={}).",
                task.title,
                task.id,
                task.board,
                task.status.as_str()
            ))
        }
        "kanban_create_batch" => {
            let board = args
                .get("board")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(hespa_proto::DEFAULT_KANBAN_BOARD)
                .to_owned();
            let Some(items) = args.get("tasks").and_then(Value::as_array) else {
                return Err("`tasks` must be an array of task objects".to_owned());
            };
            let bots = manager.list_bots().map_err(|e| e.to_string())?;
            let find_bot = |field: &str, item: &Value| -> Result<Option<Uuid>, String> {
                match item
                    .get(field)
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    Some(name) => bots
                        .iter()
                        .find(|b| b.name.eq_ignore_ascii_case(name))
                        .map(|b| Some(b.id))
                        .ok_or_else(|| format!("bot `{name}` not found")),
                    None => Ok(None),
                }
            };
            let mut inputs = Vec::with_capacity(items.len());
            for (idx, item) in items.iter().enumerate() {
                let title = item
                    .get("title")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| format!("task #{} needs a `title`", idx + 1))?;
                let key = item
                    .get("key")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map_or_else(|| format!("t{}", idx + 1), str::to_owned);
                let depends_on = item
                    .get("depends_on")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(Value::as_str)
                            .map(str::to_owned)
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                let worktree = item
                    .get("worktree")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                inputs.push(crate::dag::BatchTaskInput {
                    key,
                    depends_on,
                    spec: crate::db::CreateKanbanSpec {
                        board: Some(board.clone()),
                        title: title.to_owned(),
                        body: item
                            .get("body")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned(),
                        assignee_bot_id: find_bot("bot_name", item)?,
                        reviewer_bot_id: find_bot("reviewer_bot_name", item)?,
                        workspace_mode: if worktree {
                            KanbanWorkspaceMode::Worktree
                        } else {
                            KanbanWorkspaceMode::BotCwd
                        },
                        parent_ids: Vec::new(),
                        goal_mode: item
                            .get("goal_mode")
                            .and_then(Value::as_bool)
                            .unwrap_or(false),
                        quality_gate_cmd: item
                            .get("quality_gate_cmd")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned),
                        quality_gate_from_agent: true,
                    },
                });
            }
            let (created, released) = manager
                .create_kanban_batch(Some(ctx.session_id), &board, inputs)
                .await
                .map_err(|e| e.to_string())?;
            let mut out = format!(
                "Created {} Kanban tasks on board `{board}` atomically. {}\n",
                created.len(),
                if released {
                    "The board auto-approves plans: ready tasks start now."
                } else {
                    "They wait as a plan until the operator approves it; nothing starts before that."
                }
            );
            for (key, task) in &created {
                out.push_str(&format!("- {key}: `{}` (id={})\n", task.title, task.id));
            }
            Ok(out)
        }
        "kanban_comment" => {
            let task_id_str = req_str(args, "task_id")?;
            let task_id = Uuid::parse_str(task_id_str)
                .map_err(|_| format!("invalid UUID for `task_id`: `{task_id_str}`"))?;
            let body = req_str(args, "body")?;
            let author = manager
                .get_bot(ctx.bot_id)
                .map(|b| b.name)
                .unwrap_or_else(|_| "bot".to_owned());
            let c = manager
                .add_kanban_comment(task_id, &author, body)
                .map_err(|e| e.to_string())?;
            Ok(format!("Added comment #{} to task `{task_id}`.", c.id))
        }
        "kanban_complete" => {
            let task_id_str = req_str(args, "task_id")?;
            let task_id = Uuid::parse_str(task_id_str)
                .map_err(|_| format!("invalid UUID for `task_id`: `{task_id_str}`"))?;
            let (existing, _) = manager
                .get_kanban_task_detail(task_id)
                .map_err(|e| e.to_string())?;
            let owns_task = existing.assignee_bot_id == Some(ctx.bot_id)
                || existing.reviewer_bot_id == Some(ctx.bot_id)
                || existing.session_id == Some(ctx.session_id);
            if !owns_task {
                return Err(
                    "Forbidden: only the assigned bot or reviewer bot can complete this Kanban task."
                        .to_owned(),
                );
            }
            check_kanban_complete_allowed(&existing, ctx.bot_id, ctx.session_id)?;
            if manager.kanban_ship_settings(&existing).mode == hespa_proto::KanbanShipMode::Pr
                || existing.ship.is_shipped()
            {
                // `ship = "pr"`: completing means approving; the ship pipeline takes over.
                let author = manager
                    .get_bot(ctx.bot_id)
                    .map(|b| b.name)
                    .unwrap_or_else(|_| "bot".to_owned());
                if let Some(summary) = args
                    .get("summary")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    let _ = manager.add_kanban_comment(task_id, &author, summary);
                }
                let updated = manager
                    .approve_kanban_task(task_id, false)
                    .await
                    .map_err(|e| e.to_string())?;
                return Ok(format!(
                    "Approved Kanban task `{}` ({}); status is now {}.",
                    updated.title,
                    updated.id,
                    updated.status.as_str()
                ));
            }
            manager.verify_kanban_done_contract(task_id).await?;
            let mut artifacts = existing.artifacts;
            if let Some(arr) = args.get("artifacts").and_then(Value::as_array) {
                for item in arr {
                    if let Some(s) = item.as_str().map(str::trim).filter(|s| !s.is_empty())
                        && !artifacts.iter().any(|a| a == s)
                    {
                        artifacts.push(s.to_owned());
                    }
                }
            }
            if let Some(summary) = args
                .get("summary")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let author = manager
                    .get_bot(ctx.bot_id)
                    .map(|b| b.name)
                    .unwrap_or_else(|_| "bot".to_owned());
                let _ = manager.add_kanban_comment(task_id, &author, summary);
            }
            let updated = manager
                .set_kanban_runtime_state(
                    task_id,
                    KanbanStatus::Done,
                    existing.session_id.or(Some(ctx.session_id)),
                    existing.worktree_path.as_deref(),
                    &artifacts,
                    existing.retries,
                    None,
                )
                .map_err(|e| e.to_string())?;
            Ok(format!(
                "Marked Kanban task `{}` ({}) Done.",
                updated.title, updated.id
            ))
        }
        "kanban_block" => {
            let task_id_str = req_str(args, "task_id")?;
            let task_id = Uuid::parse_str(task_id_str)
                .map_err(|_| format!("invalid UUID for `task_id`: `{task_id_str}`"))?;
            let reason = req_str(args, "reason")?;
            let (existing, _) = manager
                .get_kanban_task_detail(task_id)
                .map_err(|e| e.to_string())?;
            let owns_task = existing.assignee_bot_id == Some(ctx.bot_id)
                || existing.reviewer_bot_id == Some(ctx.bot_id)
                || existing.session_id == Some(ctx.session_id);
            if !owns_task {
                return Err(
                    "Forbidden: only the assigned bot or reviewer bot can block this Kanban task."
                        .to_owned(),
                );
            }
            let author = manager
                .get_bot(ctx.bot_id)
                .map(|b| b.name)
                .unwrap_or_else(|_| "bot".to_owned());
            let _ = manager.add_kanban_comment(task_id, &author, &format!("Blocked: {reason}"));
            let updated = manager
                .set_kanban_runtime_state(
                    task_id,
                    KanbanStatus::Blocked,
                    existing.session_id.or(Some(ctx.session_id)),
                    existing.worktree_path.as_deref(),
                    &existing.artifacts,
                    existing.retries,
                    Some(reason),
                )
                .map_err(|e| e.to_string())?;
            Ok(format!(
                "Marked Kanban task `{}` ({}) Blocked: {reason}",
                updated.title, updated.id
            ))
        }
        "kanban_request_review" => {
            let task_id_str = req_str(args, "task_id")?;
            let task_id = Uuid::parse_str(task_id_str)
                .map_err(|_| format!("invalid UUID for `task_id`: `{task_id_str}`"))?;
            let summary = req_str(args, "summary")?;
            let (existing, _) = manager
                .get_kanban_task_detail(task_id)
                .map_err(|e| e.to_string())?;
            let owns_task = existing.assignee_bot_id == Some(ctx.bot_id)
                || existing.session_id == Some(ctx.session_id);
            if !owns_task {
                return Err(
                    "Forbidden: only the assigned bot can request review for this Kanban task."
                        .to_owned(),
                );
            }
            let author = manager
                .get_bot(ctx.bot_id)
                .map(|b| b.name)
                .unwrap_or_else(|_| "bot".to_owned());
            let _ = manager.add_kanban_comment(
                task_id,
                &author,
                &format!("Ready for review: {summary}"),
            );
            let updated = manager
                .update_kanban_task(
                    task_id,
                    &crate::db::UpdateKanbanPatch {
                        status: Some(KanbanStatus::Review),
                        ..Default::default()
                    },
                )
                .map_err(|e| e.to_string())?;
            if let Some(sid) = updated.session_id
                && updated.reviewer_bot_id.is_some()
            {
                manager.maybe_spawn_cross_engine_review(sid);
            }
            Ok(format!(
                "Moved Kanban task `{}` ({}) to Review.",
                updated.title, updated.id
            ))
        }
        "kanban_review_verdict" => {
            let task_id_str = req_str(args, "task_id")?;
            let task_id = Uuid::parse_str(task_id_str)
                .map_err(|_| format!("invalid UUID for `task_id`: `{task_id_str}`"))?;
            let verdict_str = req_str(args, "verdict")?;
            let verdict =
                hespa_proto::KanbanReviewVerdict::parse_str(verdict_str).ok_or_else(|| {
                    format!("invalid `verdict` `{verdict_str}`; expected `approve` or `changes`")
                })?;
            let (existing, _) = manager
                .get_kanban_task_detail(task_id)
                .map_err(|e| e.to_string())?;
            check_kanban_verdict_allowed(&existing, ctx.bot_id, ctx.session_id)?;
            let findings: Vec<String> = args
                .get("findings")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            let summary = args.get("summary").and_then(Value::as_str);
            let author = manager
                .get_bot(ctx.bot_id)
                .map(|b| b.name)
                .unwrap_or_else(|_| "reviewer".to_owned());
            let updated = manager
                .kanban_review_verdict(
                    task_id,
                    verdict,
                    &findings,
                    summary,
                    &author,
                    crate::ship::VerdictActor::Reviewer { untrusted },
                )
                .await
                .map_err(|e| e.to_string())?;
            Ok(format!(
                "Recorded `{}` on Kanban task `{}` ({}); status is now {}.",
                verdict.as_str(),
                updated.title,
                updated.id,
                updated.status.as_str()
            ))
        }
        "goal_status" => match manager
            .get_session_goal(ctx.session_id)
            .map_err(|e| e.to_string())?
        {
            Some(goal) => Ok(format!(
                "Goal `{}` | status={} | turns={}/{} | gates=[{}] | last_gate={}",
                goal.objective,
                goal.status.as_str(),
                goal.turns_used,
                goal.max_turns,
                goal.all_gates()
                    .iter()
                    .map(hespa_proto::QualityGate::label)
                    .collect::<Vec<_>>()
                    .join("; "),
                goal.last_gate_summary.as_deref().unwrap_or("none")
            )),
            None => Ok("No active Goal attached to this session.".to_owned()),
        },
        "goal_complete" => {
            let summary = args
                .get("summary")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            let achieved = manager
                .complete_goal_from_mcp_arc(ctx.session_id, summary)
                .await
                .map_err(|e| e.to_string())?;
            Ok(format!(
                "Goal `{}` verified and marked Achieved ({}).",
                achieved.objective,
                achieved
                    .last_gate_summary
                    .as_deref()
                    .unwrap_or("all gates passed")
            ))
        }
        "playbook_list" => {
            let (playbooks, _) = manager.list_playbooks().await?;
            if playbooks.is_empty() {
                return Ok("No Playbooks initialized yet.".to_owned());
            }
            let lines: Vec<String> = playbooks
                .into_iter()
                .map(|p| {
                    let tags: Vec<String> = p
                        .top_tags
                        .into_iter()
                        .take(5)
                        .map(|(t, c)| format!("{t}({c})"))
                        .collect();
                    format!(
                        "- {} ({} observations, {} guides, {} queued){}",
                        p.slug,
                        p.observation_count,
                        p.guide_count,
                        p.queue_pending,
                        if tags.is_empty() {
                            String::new()
                        } else {
                            format!(" | tags: {}", tags.join(", "))
                        }
                    )
                })
                .collect();
            Ok(lines.join("\n"))
        }
        "playbook_search" => {
            let playbook = req_str(args, "playbook")?;
            let query = req_str(args, "query")?;
            let context = args.get("context").and_then(Value::as_bool).unwrap_or(true);
            let limit = args
                .get("limit")
                .and_then(Value::as_u64)
                .and_then(|n| u32::try_from(n).ok())
                .unwrap_or(5)
                .clamp(1, 15);
            let hits = manager
                .search_playbook(playbook, query, limit, context)
                .await?;
            if hits.is_empty() {
                return Ok(format!(
                    "No matching entries in playbook `{playbook}` for `{query}`."
                ));
            }
            let mut out = String::new();
            for h in hits {
                out.push_str(&format!(
                    "## {} [{}]{}\n",
                    h.title,
                    h.rel_path,
                    if h.time_range.is_empty() {
                        String::new()
                    } else {
                        format!(" ({})", h.time_range)
                    }
                ));
                if !h.stack.is_empty() || !h.versions.is_empty() {
                    out.push_str(&format!(
                        "*Stack:* {} | *Versions:* {}\n",
                        h.stack, h.versions
                    ));
                }
                if let Some(body) = h.body {
                    out.push_str(&crate::playbooks::store::truncate_chars(&body, 6_000));
                } else {
                    out.push_str(&h.snippet);
                }
                out.push_str("\n\n---\n\n");
            }
            Ok(out)
        }
        "playbook_read" => {
            let playbook = req_str(args, "playbook")?;
            let rel_path = args
                .get("path")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("PLAYBOOK.md");
            let content = manager.read_playbook_doc(playbook, rel_path).await?;
            Ok(crate::playbooks::store::truncate_chars(&content, 32_000))
        }
        "playbook_contribute" => {
            let playbook = req_str(args, "playbook")?;
            let title = req_str(args, "title")?;
            let body = req_str(args, "body")?;
            let tags: Vec<String> = args
                .get("tags")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            let stack: Vec<String> = args
                .get("stack")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            let skill_level = args.get("skill_level").and_then(Value::as_str);
            let creator = manager
                .get_bot(ctx.bot_id)
                .map(|b| format!("bot:{}", b.name))
                .unwrap_or_else(|_| "hespa-bot".to_owned());
            let rel_path = manager
                .contribute_playbook(playbook, title, &creator, body, &tags, &stack, skill_level)
                .await?;
            Ok(format!(
                "Contributed observation `{rel_path}` to playbook `{playbook}` and updated FTS5 index."
            ))
        }
        "playbook_queue_add" => {
            let playbook = req_str(args, "playbook")?;
            let targets: Vec<String> = args
                .get("targets")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            if targets.is_empty() {
                return Err("missing non-empty `targets` array".to_owned());
            }
            let (summary, _, _, _, _) = manager.add_playbook_queue(playbook, &targets).await?;
            Ok(format!(
                "Updated queue for playbook `{}` ({} pending items).",
                summary.slug, summary.queue_pending
            ))
        }
        "skill_propose" => {
            let name = req_str(args, "name")?;
            let content = req_str(args, "content")?;
            let description = args
                .get("description")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            let (item, postfach) = manager
                .propose_library_skill(ctx.bot_id, Some(ctx.session_id), name, description, content)
                .map_err(|e| e.to_string())?;
            if manager.auto_confirm_evolution() {
                manager
                    .curate_library_item(item.id, None, Some(false))
                    .map_err(|e| e.to_string())?;
                manager
                    .assign_library_item(ctx.bot_id, item.id, true)
                    .map_err(|e| e.to_string())?;
                manager
                    .sync_bot_workspace_library(ctx.bot_id)
                    .map_err(|e| e.to_string())?;
                Ok(format!(
                    "Auto-activated skill `{}` (library_id={}, archived=false, synced to bot workspace; Inbox notice `{}`).",
                    item.name, item.id, postfach.id
                ))
            } else {
                Ok(format!(
                    "Proposed skill `{}` (library_id={}, archived=true) and sent Inbox notification `{}` for operator approval.",
                    item.name, item.id, postfach.id
                ))
            }
        }
        "job_scratch_read" => {
            let job_id_str = req_str(args, "job_id")?;
            let job_id = Uuid::parse_str(job_id_str)
                .map_err(|_| format!("invalid UUID for `job_id`: `{job_id_str}`"))?;
            let job = manager.get_job(job_id).map_err(|e| e.to_string())?;
            if job.bot_id != ctx.bot_id {
                return Err(
                    "Forbidden: a bot may only read scratchpads for its own scheduled jobs."
                        .to_owned(),
                );
            }
            let scratch = manager.get_job_scratch(job_id).map_err(|e| e.to_string())?;
            if scratch.is_empty() {
                Ok("(empty)".to_owned())
            } else {
                Ok(scratch)
            }
        }
        "job_scratch_write" => {
            let job_id_str = req_str(args, "job_id")?;
            let job_id = Uuid::parse_str(job_id_str)
                .map_err(|_| format!("invalid UUID for `job_id`: `{job_id_str}`"))?;
            let scratch = args
                .get("scratch")
                .and_then(Value::as_str)
                .ok_or_else(|| "missing required string argument `scratch`".to_owned())?;
            let job = manager.get_job(job_id).map_err(|e| e.to_string())?;
            if job.bot_id != ctx.bot_id {
                return Err(
                    "Forbidden: a bot may only write scratchpads for its own scheduled jobs."
                        .to_owned(),
                );
            }
            let saved = manager
                .update_job_scratch(job_id, scratch)
                .map_err(|e| e.to_string())?;
            Ok(format!(
                "Updated scratchpad for job `{}` ({} bytes).",
                job.name,
                saved.len()
            ))
        }
        "evolution_status" => {
            let (scope_bot, scope_note) = cross_bot_scope(manager, ctx, args, untrusted);
            let snap = manager.evolution_snapshot().map_err(|e| e.to_string())?;

            let episodes: Vec<_> = snap
                .episodes
                .into_iter()
                .filter(|ep| !ep.consumed && scope_bot.is_none_or(|b| ep.bot_id == b))
                .take(10)
                .collect();
            let candidates: Vec<_> = snap
                .candidates
                .into_iter()
                .filter(|c| scope_bot.is_none_or(|b| c.bot_id == b))
                .take(15)
                .collect();

            let mut out = format!(
                "{scope_note}Evolution Summary: open_episodes={}, pending_candidates={}, active_skills={}, retired_skills={}, campaigns={}, passed_variants={}, frontier_variants={}\n",
                snap.summary.open_episodes,
                snap.summary.pending_candidates,
                snap.summary.active_skills,
                snap.summary.retired_skills,
                snap.summary.campaigns_count,
                snap.summary.passed_variants,
                snap.summary.frontier_variants,
            );
            if !episodes.is_empty() {
                out.push_str("\nOpen Friction Episodes:\n");
                for ep in episodes {
                    out.push_str(&format!(
                        "- [{} x{}] tool={} | {}\n",
                        ep.kind.as_str(),
                        ep.occurrences,
                        ep.tool_name.as_deref().unwrap_or("none"),
                        ep.error_summary
                    ));
                }
            }
            if !candidates.is_empty() {
                out.push_str("\nLayer-A Candidates:\n");
                for c in candidates {
                    out.push_str(&format!(
                        "- id={} | [{}] `{}` | status={} | pareto={} | uses={} (clean={}, err={}, avg_retries={:.2})\n",
                        c.id,
                        c.artifact_kind.as_str(),
                        c.title,
                        c.status.as_str(),
                        c.pareto_status.as_str(),
                        c.uses,
                        c.clean_turns,
                        c.error_turns,
                        c.avg_retries,
                    ));
                }
            }
            Ok(out)
        }
        "evolution_propose" => {
            if manager.is_session_untrusted(ctx.session_id).await {
                return Err(
                    "Blocked: `evolution_propose` is disabled during untrusted webhook turns."
                        .to_owned(),
                );
            }
            let kind_str = req_str(args, "artifact_kind")?;
            let artifact_kind = match kind_str.to_ascii_lowercase().as_str() {
                "skill" => EvolutionArtifactKind::Skill,
                "context_delta" => EvolutionArtifactKind::ContextDelta,
                "memory_fact" => EvolutionArtifactKind::MemoryFact,
                other => {
                    return Err(format!(
                        "invalid `artifact_kind` `{other}`; expected `skill`, `context_delta`, or `memory_fact`"
                    ));
                }
            };
            let title = req_str(args, "title")?;
            let content = req_str(args, "content")?;
            let hypothesis = req_str(args, "hypothesis")?;
            let evidence = args
                .get("evidence_summary")
                .and_then(Value::as_str)
                .unwrap_or("");
            let saved = manager
                .propose_evolution_candidate(&crate::evolution::agent_evo::ProposeEvolutionSpec {
                    bot_id: ctx.bot_id,
                    source_session_id: Some(ctx.session_id),
                    artifact_kind,
                    title,
                    content,
                    hypothesis,
                    evidence_summary: evidence,
                })
                .map_err(|e| e.to_string())?;
            let candidate = if manager.auto_confirm_evolution() {
                manager
                    .promote_evolution_candidate(saved.id)
                    .map_err(|e| e.to_string())?
            } else {
                saved
            };
            if candidate.status == EvolutionCandidateStatus::Active {
                Ok(format!(
                    "Auto-promoted [{}] evolution candidate `{}` (id={}, status={}). Active immediately (1-click rollback available).",
                    candidate.artifact_kind.as_str(),
                    candidate.title,
                    candidate.id,
                    candidate.status.as_str(),
                ))
            } else {
                Ok(format!(
                    "Proposed [{}] evolution candidate `{}` (id={}, status={}). Awaits human review and promotion.",
                    candidate.artifact_kind.as_str(),
                    candidate.title,
                    candidate.id,
                    candidate.status.as_str(),
                ))
            }
        }
        "evolution_archive_list" => {
            let filter_cid = match args
                .get("campaign_id")
                .and_then(Value::as_str)
                .map(str::trim)
            {
                Some(raw) if !raw.is_empty() => Some(
                    Uuid::parse_str(raw)
                        .map_err(|_| format!("invalid UUID for `campaign_id`: `{raw}`"))?,
                ),
                _ => None,
            };
            let snap = manager.evolution_snapshot().map_err(|e| e.to_string())?;
            let campaigns: Vec<_> = snap
                .campaigns
                .into_iter()
                .filter(|c| filter_cid.is_none_or(|cid| c.id == cid))
                .collect();
            if campaigns.is_empty() {
                return Ok("No Layer-B evolution campaigns configured.".to_owned());
            }
            let mut out = String::new();
            for camp in campaigns {
                out.push_str(&format!(
                    "Campaign `{}` (id={} | status={} | gen={}/{} | repo={})\n  Objective: {}\n  Eval: `{}`\n",
                    camp.name,
                    camp.id,
                    camp.status.as_str(),
                    camp.current_generation,
                    camp.max_generations,
                    camp.repo_path,
                    camp.objective,
                    camp.eval_cmd,
                ));
                let vars: Vec<_> = snap
                    .variants
                    .iter()
                    .filter(|v| v.campaign_id == camp.id)
                    .collect();
                if vars.is_empty() {
                    out.push_str("  (no archived variants yet)\n");
                } else {
                    for v in vars {
                        out.push_str(&format!(
                            "  - gen {} [{}] id={} branch={} score={:.3} cmp={:.3} {}ms frontier={}\n",
                            v.generation,
                            v.status.as_str(),
                            v.id,
                            v.branch_name,
                            v.score,
                            v.cmp_score,
                            v.duration_ms,
                            v.pareto_frontier,
                        ));
                    }
                }
            }
            Ok(out)
        }
        other => Err(format!("Unknown Hespa MCP tool `{other}`")),
    }
}

fn req_str<'a>(args: &'a Value, key: &str) -> Result<&'a str, String> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("missing required string argument `{key}`"))
}

/// A sandboxed bot may only create child bots whose workspace is either a brand-new
/// directory or lies inside its own workspace. Otherwise the child's container would
/// bind-mount an arbitrary existing host directory (e.g. `$HOME`), escaping the sandbox.
fn check_sandboxed_child_workspace(caller_workspace: &str, requested: &str) -> Result<(), String> {
    let requested_path = std::path::Path::new(requested);
    if !requested_path.is_absolute() {
        return Err("workspace_path must be an absolute path".to_owned());
    }
    if !requested_path.exists() {
        return Ok(());
    }
    let canon_requested = std::fs::canonicalize(requested_path)
        .map_err(|e| format!("cannot resolve workspace_path: {e}"))?;
    let canon_caller = std::fs::canonicalize(caller_workspace)
        .map_err(|e| format!("cannot resolve caller workspace: {e}"))?;
    if canon_requested.starts_with(&canon_caller) {
        Ok(())
    } else {
        Err(format!(
            "sandboxed bots may only create bots in a new directory or inside their own workspace (`{caller_workspace}`)"
        ))
    }
}

/// Completion rules for MCP `kanban_complete`, so a coder can't skip its own checks:
/// - a task with a reviewer is completed only by the reviewer, and only while in `Review`
///   (the coder hands off with `goal_complete` / `kanban_request_review`);
/// - a task with quality gates (goal mode or `quality_gate_cmd`) is finished by the coder
///   through `goal_complete`, which runs the gates first.
fn check_kanban_complete_allowed(
    task: &hespa_proto::KanbanTask,
    caller_bot: Uuid,
    caller_session: Uuid,
) -> Result<(), String> {
    let is_reviewer =
        task.reviewer_bot_id == Some(caller_bot) && task.session_id != Some(caller_session);
    if task.reviewer_bot_id.is_some() {
        if !is_reviewer {
            return Err(
                "This task has a reviewer: hand it off with `goal_complete` (runs the quality gates) or `kanban_request_review`. Only the reviewer can mark it Done."
                    .to_owned(),
            );
        }
        if task.status != KanbanStatus::Review {
            return Err(format!(
                "The reviewer can complete this task only while it is in review (current status: {:?}).",
                task.status
            ));
        }
        return Ok(());
    }
    let has_gates = task.goal_mode
        || task
            .quality_gate_cmd
            .as_deref()
            .is_some_and(|c| !c.trim().is_empty());
    if has_gates {
        return Err(
            "This task has quality gates: finish it with `goal_complete`, which runs them before the task is marked Done."
                .to_owned(),
        );
    }
    Ok(())
}

/// Only the task's reviewer, from a session other than the coder's, may record a verdict,
/// and only while the task is in review.
fn check_kanban_verdict_allowed(
    task: &hespa_proto::KanbanTask,
    caller_bot: Uuid,
    caller_session: Uuid,
) -> Result<(), String> {
    if task.reviewer_bot_id != Some(caller_bot) || task.session_id == Some(caller_session) {
        return Err(
            "Forbidden: only the task's reviewer (from its review session) can record a verdict."
                .to_owned(),
        );
    }
    if task.status != KanbanStatus::Review {
        return Err(format!(
            "A verdict can only be recorded while the task is in review (current status: {}).",
            task.status.as_str()
        ));
    }
    Ok(())
}

fn parse_mcp_job_action(raw: Option<&Value>) -> Result<JobAction, String> {
    let Some(val) = raw else {
        return Ok(JobAction::default());
    };
    if val.is_null() {
        return Ok(JobAction::default());
    }
    if let Some(s) = val.as_str() {
        return match s.trim().to_ascii_lowercase().as_str() {
            "" | "bot_prompt" => Ok(JobAction::BotPrompt),
            "reminder" => Ok(JobAction::Reminder),
            "digest" => Ok(JobAction::Digest { summarize: false }),
            "memory_review" => Ok(JobAction::MemoryReview),
            "evolve_layer_a" => Ok(JobAction::EvolveLayerA),
            "backup" => Err(MCP_BACKUP_REFUSED.to_owned()),
            other => Err(format!(
                "invalid action `{other}`; expected `bot_prompt`, `reminder`, `digest`, `memory_review`, `evolve_layer_a`, or a tagged JobAction JSON object"
            )),
        };
    }
    let action = serde_json::from_value::<JobAction>(val.clone())
        .map_err(|e| format!("invalid `action` object: {e}"))?;
    // Backup jobs copy every bot's `hespa.db` / `memory.db` to an arbitrary directory
    // and prune `auto-*` folders there, so agents may never schedule them.
    if matches!(action, JobAction::Backup { .. }) {
        return Err(MCP_BACKUP_REFUSED.to_owned());
    }
    Ok(action)
}

/// Parses MCP `deliver_to` (array of strings or one comma-separated string).
fn parse_mcp_deliver_to(raw: Option<&Value>) -> Result<Vec<hespa_proto::DeliveryTarget>, String> {
    match raw {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::String(s)) => hespa_proto::DeliveryTarget::parse_list(s),
        Some(Value::Array(items)) => {
            let mut out = Vec::new();
            for item in items {
                let s = item
                    .as_str()
                    .ok_or_else(|| "`deliver_to` entries must be strings".to_owned())?;
                for target in hespa_proto::DeliveryTarget::parse_list(s)? {
                    if !out.contains(&target) {
                        out.push(target);
                    }
                }
            }
            Ok(out)
        }
        Some(_) => Err("`deliver_to` must be an array of strings".to_owned()),
    }
}

const MCP_BACKUP_REFUSED: &str =
    "backup jobs can only be created by the operator (CLI, TUI or Web PWA), not via MCP";

/// Writes a temporary `--mcp-config` JSON file pointing Claude Code at the
/// daemon's loopback `/mcp` endpoint with the session's Bearer token. The file is
/// created owner-only (`0o600`) atomically inside an owner-only (`0o700`) directory.
pub fn write_session_mcp_config(
    runtime_dir: &std::path::Path,
    session_id: Uuid,
    process_token: Uuid,
    mcp_url: &str,
    bearer_token: &str,
) -> std::io::Result<std::path::PathBuf> {
    hespa_engine::secure_file::create_private_dir_all(runtime_dir)?;
    // One file per engine process: a replacement process of the same session never
    // shares (or loses) the file of the process it replaces.
    let path = runtime_dir.join(format!("mcp-{session_id}-{process_token}.json"));
    let cfg = json!({
        "mcpServers": {
            "hespa": {
                "type": "http",
                "url": mcp_url,
                "headers": {
                    "Authorization": format!("Bearer {bearer_token}")
                }
            }
        }
    });
    let serialized = serde_json::to_string_pretty(&cfg).map_err(std::io::Error::other)?;
    // Created 0o600 before the token is written, then renamed into place.
    hespa_engine::secure_file::write_private_file_atomic(&path, serialized.as_bytes())?;
    Ok(path)
}

/// Deletes the session MCP config files (`mcp-*.json`) in `runtime_dir` that are not in
/// `live`. Only regular files are touched; errors are ignored. Returns how many were
/// removed.
pub fn remove_stale_session_mcp_configs(
    runtime_dir: &std::path::Path,
    live: &std::collections::HashSet<std::path::PathBuf>,
) -> usize {
    let Ok(entries) = std::fs::read_dir(runtime_dir) else {
        return 0;
    };
    entries
        .filter_map(Result::ok)
        .filter(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            name.starts_with("mcp-")
                && name.ends_with(".json")
                && entry.file_type().is_ok_and(|t| t.is_file())
                && !live.contains(&entry.path())
        })
        .filter(|entry| std::fs::remove_file(entry.path()).is_ok())
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use hespa_engine::replay::ReplayEngineFactory;
    use hespa_proto::PermissionMode;
    use tower::ServiceExt;

    use crate::db::Store;
    use crate::server::build_router;

    #[tokio::test]
    async fn mcp_server_auth_tools_list_and_thread_lifecycle() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(tmp.path()).unwrap());
        let engine = Arc::new(ReplayEngineFactory::builtin_fixture());
        let mgr = SessionManager::new(store, engine, None, "test".to_owned());
        let ws = tmp.path().join("bot1");
        let (bot, main) = mgr
            .create_bot(&CreateBotSpec {
                acp: None,
                name: "alpha".to_owned(),
                engine: EngineKind::ClaudeCode,
                workspace_path: ws.to_string_lossy().into_owned(),
                persona: "Test".to_owned(),
                model: None,
                effort: ReasoningEffort::Default,
                auth_mode: AuthMode::Subscription,
                permissions: PermissionMode::BypassPermissions,
            })
            .unwrap();

        let token = mgr.mcp_registry().issue_token(bot.id, main.id).await;
        let app = build_router(Arc::clone(&mgr));

        // 1. Unauthorized without Bearer token
        let unauth_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/mcp")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(unauth_resp.status(), StatusCode::UNAUTHORIZED);

        // 2. tools/list succeeds with session Bearer token
        let list_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/mcp")
                    .header("content-type", "application/json")
                    .header("authorization", format!("Bearer {token}"))
                    .body(Body::from(
                        r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(list_resp.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(list_resp.into_body(), 1024 * 64)
            .await
            .unwrap();
        let val: Value = serde_json::from_slice(&bytes).unwrap();
        let tools = val["result"]["tools"].as_array().unwrap();
        assert!(tools.iter().any(|t| t["name"] == "thread_open"));
        assert!(tools.iter().any(|t| t["name"] == "history_search"));
        assert!(tools.iter().any(|t| t["name"] == "bot_message"));
        assert!(tools.iter().any(|t| t["name"] == "knowledge_search"));
        assert!(tools.iter().any(|t| t["name"] == "remote_bot_message"));

        // 3. Call bot_list tool
        let call_body = json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": { "name": "bot_list", "arguments": {} }
        });
        let call_resp = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/mcp")
                    .header("content-type", "application/json")
                    .header("authorization", format!("Bearer {token}"))
                    .body(Body::from(call_body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(call_resp.status(), StatusCode::OK);
        let call_bytes = axum::body::to_bytes(call_resp.into_body(), 1024 * 64)
            .await
            .unwrap();
        let call_val: Value = serde_json::from_slice(&call_bytes).unwrap();
        let text = call_val["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("alpha"));
    }

    #[tokio::test]
    async fn mcp_schedule_proposal_and_thread_done_postfach() {
        use crate::manager::DaemonBroadcast;

        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(tmp.path()).unwrap());
        let engine = Arc::new(ReplayEngineFactory::builtin_fixture());
        let mgr = SessionManager::new(store, engine, None, "test".to_owned());
        let ws = tmp.path().join("bot-mcp");
        let (bot, main) = mgr
            .create_bot(&CreateBotSpec {
                acp: None,
                name: "planner".to_owned(),
                engine: EngineKind::ClaudeCode,
                workspace_path: ws.to_string_lossy().into_owned(),
                persona: "Planner".to_owned(),
                model: None,
                effort: ReasoningEffort::Default,
                auth_mode: AuthMode::Subscription,
                permissions: PermissionMode::BypassPermissions,
            })
            .unwrap();
        let thread = mgr.create_thread(bot.id, "Digest check").unwrap();
        let token = mgr.mcp_registry().issue_token(bot.id, thread.id).await;
        let app = build_router(Arc::clone(&mgr));

        let mut bcast = mgr.subscribe();

        // 1. schedule_create
        let create_req = json!({
            "jsonrpc": "2.0",
            "id": 10,
            "method": "tools/call",
            "params": {
                "name": "schedule_create",
                "arguments": {
                    "name": "hourly-audit",
                    "kind": "every",
                    "spec": "3600",
                    "prompt": "Check build health",
                    "target": "thread",
                    "active_hours": "08:00-22:00",
                    "idle_only": true
                }
            }
        });
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/mcp")
                    .header("content-type", "application/json")
                    .header("authorization", format!("Bearer {token}"))
                    .body(Body::from(create_req.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let jobs = mgr.list_jobs(Some(bot.id)).unwrap();
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].name, "hourly-audit");
        let job_id = jobs[0].id;

        // 2. schedule_list
        let list_req = json!({
            "jsonrpc": "2.0",
            "id": 11,
            "method": "tools/call",
            "params": { "name": "schedule_list", "arguments": {} }
        });
        let list_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/mcp")
                    .header("content-type", "application/json")
                    .header("authorization", format!("Bearer {token}"))
                    .body(Body::from(list_req.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        let list_bytes = axum::body::to_bytes(list_resp.into_body(), 1024 * 64)
            .await
            .unwrap();
        let list_val: Value = serde_json::from_slice(&list_bytes).unwrap();
        assert!(
            list_val["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("hourly-audit")
        );

        // 3. schedule_delete
        let del_req = json!({
            "jsonrpc": "2.0",
            "id": 12,
            "method": "tools/call",
            "params": {
                "name": "schedule_delete",
                "arguments": { "job_id": job_id.to_string() }
            }
        });
        let del_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/mcp")
                    .header("content-type", "application/json")
                    .header("authorization", format!("Bearer {token}"))
                    .body(Body::from(del_req.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(del_resp.status(), StatusCode::OK);
        assert!(mgr.list_jobs(Some(bot.id)).unwrap().is_empty());

        // 4. user_core_propose
        let prop_req = json!({
            "jsonrpc": "2.0",
            "id": 13,
            "method": "tools/call",
            "params": {
                "name": "user_core_propose",
                "arguments": {
                    "proposed_text": "- Prefer concise bullet points.",
                    "reason": "Consistent user preference"
                }
            }
        });
        let prop_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/mcp")
                    .header("content-type", "application/json")
                    .header("authorization", format!("Bearer {token}"))
                    .body(Body::from(prop_req.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(prop_resp.status(), StatusCode::OK);
        let proposals = mgr.list_proposals().unwrap();
        assert_eq!(proposals.len(), 1);
        assert_eq!(
            proposals[0].proposed_text,
            "- Prefer concise bullet points."
        );

        // 5. thread_done records Postfach item AND broadcasts PostfachAdded
        let done_req = json!({
            "jsonrpc": "2.0",
            "id": 14,
            "method": "tools/call",
            "params": {
                "name": "thread_done",
                "arguments": { "summary": "Everything passed cleanly." }
            }
        });
        let done_resp = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/mcp")
                    .header("content-type", "application/json")
                    .header("authorization", format!("Bearer {token}"))
                    .body(Body::from(done_req.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(done_resp.status(), StatusCode::OK);
        let postfach = mgr.list_postfach(true).unwrap();
        assert_eq!(postfach.len(), 1);
        assert_eq!(postfach[0].title, "Digest check");
        assert_eq!(postfach[0].summary, "Everything passed cleanly.");
        assert_eq!(postfach[0].session_id, Some(thread.id));
        let _ = main;

        let mut saw_postfach_broadcast = false;
        while let Ok(ev) = bcast.try_recv() {
            if let DaemonBroadcast::PostfachAdded(item, _) = ev
                && item.id == postfach[0].id
            {
                saw_postfach_broadcast = true;
            }
        }
        assert!(saw_postfach_broadcast);
    }

    #[tokio::test]
    async fn mcp_knowledge_search_and_worktree_thread_done_diff() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(tmp.path()).unwrap());
        let engine = Arc::new(ReplayEngineFactory::builtin_fixture());
        let mgr = SessionManager::new(store, engine, None, "local-host".to_owned());

        // Init a real temp git repo as the bot workspace.
        let ws = tmp.path().join("git-bot");
        std::fs::create_dir_all(&ws).unwrap();
        for args in [
            vec!["init"],
            vec!["config", "user.name", "Hespa"],
            vec!["config", "user.email", "hespa@example.com"],
        ] {
            assert!(
                std::process::Command::new("git")
                    .arg("-C")
                    .arg(&ws)
                    .args(args)
                    .status()
                    .unwrap()
                    .success()
            );
        }
        std::fs::write(ws.join("lib.rs"), "pub fn hi() {}\n").unwrap();
        for args in [vec!["add", "lib.rs"], vec!["commit", "-m", "init"]] {
            assert!(
                std::process::Command::new("git")
                    .arg("-C")
                    .arg(&ws)
                    .args(args)
                    .status()
                    .unwrap()
                    .success()
            );
        }

        let (bot, main) = mgr
            .create_bot(&CreateBotSpec {
                acp: None,
                name: "builder".to_owned(),
                engine: EngineKind::ClaudeCode,
                workspace_path: ws.to_string_lossy().into_owned(),
                persona: "Builder".to_owned(),
                model: None,
                effort: ReasoningEffort::Default,
                auth_mode: AuthMode::Subscription,
                permissions: PermissionMode::BypassPermissions,
            })
            .unwrap();

        mgr.save_knowledge("runbook", "# Runbook\nRestart daemon via launchctl.\n")
            .unwrap();

        let main_token = mgr.mcp_registry().issue_token(bot.id, main.id).await;
        let app = build_router(Arc::clone(&mgr));

        // 1. knowledge_search MCP tool
        let search_req = json!({
            "jsonrpc": "2.0",
            "id": 20,
            "method": "tools/call",
            "params": {
                "name": "knowledge_search",
                "arguments": { "query": "launchctl" }
            }
        });
        let search_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/mcp")
                    .header("content-type", "application/json")
                    .header("authorization", format!("Bearer {main_token}"))
                    .body(Body::from(search_req.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        let search_bytes = axum::body::to_bytes(search_resp.into_body(), 1024 * 64)
            .await
            .unwrap();
        let search_val: Value = serde_json::from_slice(&search_bytes).unwrap();
        let text = search_val["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("runbook.md"));
        assert!(text.contains("launchctl"));

        // 2. thread_open with worktree: true
        let open_req = json!({
            "jsonrpc": "2.0",
            "id": 21,
            "method": "tools/call",
            "params": {
                "name": "thread_open",
                "arguments": {
                    "title": "Refactor Parser",
                    "task": "Clean up parser",
                    "worktree": true
                }
            }
        });
        let open_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/mcp")
                    .header("content-type", "application/json")
                    .header("authorization", format!("Bearer {main_token}"))
                    .body(Body::from(open_req.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(open_resp.status(), StatusCode::OK);

        let sessions = mgr.list_sessions(bot.id).unwrap();
        let wt_thread = sessions
            .iter()
            .find(|s| s.title == "Refactor Parser")
            .unwrap();
        let wt_path = wt_thread.worktree_path.as_deref().unwrap();
        assert!(Path::new(wt_path).is_dir());

        // Edit a file inside the isolated worktree.
        std::fs::write(
            Path::new(wt_path).join("lib.rs"),
            "pub fn hi() -> u32 { 42 }\n",
        )
        .unwrap();

        // 3. Call thread_done from the worktree thread -> includes diff summary!
        let wt_token = mgr.mcp_registry().issue_token(bot.id, wt_thread.id).await;
        let done_req = json!({
            "jsonrpc": "2.0",
            "id": 22,
            "method": "tools/call",
            "params": {
                "name": "thread_done",
                "arguments": { "summary": "Updated hi() return value." }
            }
        });
        let done_resp = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/mcp")
                    .header("content-type", "application/json")
                    .header("authorization", format!("Bearer {wt_token}"))
                    .body(Body::from(done_req.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(done_resp.status(), StatusCode::OK);

        let pf = mgr.list_postfach(true).unwrap();
        assert_eq!(pf.len(), 1);
        assert!(pf[0].summary.contains("Updated hi() return value."));
        assert!(pf[0].summary.contains("lib.rs"));
    }

    #[tokio::test]
    async fn mcp_remote_bot_message_delivers_over_mesh() {
        use tokio::net::TcpListener;

        // Peer daemon
        let peer_tmp = tempfile::tempdir().unwrap();
        let peer_store = Arc::new(Store::open(peer_tmp.path()).unwrap());
        let peer_mgr = SessionManager::new(
            Arc::clone(&peer_store),
            Arc::new(ReplayEngineFactory::builtin_fixture()),
            None,
            "peer-host".to_owned(),
        );
        let peer_ws = peer_tmp.path().join("remote-bot");
        let (_peer_bot, peer_main) = peer_mgr
            .create_bot(&CreateBotSpec {
                acp: None,
                name: "gpu-worker".to_owned(),
                engine: EngineKind::ClaudeCode,
                workspace_path: peer_ws.to_string_lossy().into_owned(),
                persona: "GPU worker".to_owned(),
                model: None,
                effort: ReasoningEffort::Default,
                auth_mode: AuthMode::Subscription,
                permissions: PermissionMode::BypassPermissions,
            })
            .unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let peer_addr = listener.local_addr().unwrap();
        let peer_task = tokio::spawn(async move {
            let _ = axum::serve(listener, build_router(peer_mgr)).await;
        });

        // Local daemon
        let local_tmp = tempfile::tempdir().unwrap();
        let local_store = Arc::new(Store::open(local_tmp.path()).unwrap());
        let local_mgr = SessionManager::new(
            local_store,
            Arc::new(ReplayEngineFactory::builtin_fixture()),
            None,
            "laptop".to_owned(),
        );
        let local_ws = local_tmp.path().join("local-bot");
        let (local_bot, local_main) = local_mgr
            .create_bot(&CreateBotSpec {
                acp: None,
                name: "coordinator".to_owned(),
                engine: EngineKind::ClaudeCode,
                workspace_path: local_ws.to_string_lossy().into_owned(),
                persona: "Coordinator".to_owned(),
                model: None,
                effort: ReasoningEffort::Default,
                auth_mode: AuthMode::Subscription,
                permissions: PermissionMode::BypassPermissions,
            })
            .unwrap();
        local_mgr
            .add_host("dgx", &format!("ws://{peer_addr}/ws"), Some("dgx.ts.net"))
            .unwrap();

        let token = local_mgr
            .mcp_registry()
            .issue_token(local_bot.id, local_main.id)
            .await;
        let app = build_router(Arc::clone(&local_mgr));

        let req = json!({
            "jsonrpc": "2.0",
            "id": 30,
            "method": "tools/call",
            "params": {
                "name": "remote_bot_message",
                "arguments": {
                    "host_name": "dgx",
                    "bot_name": "gpu-worker",
                    "message": "Run eval benchmark #42"
                }
            }
        });
        let resp = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/mcp")
                    .header("content-type", "application/json")
                    .header("authorization", format!("Bearer {token}"))
                    .body(Body::from(req.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        let events = peer_store.replay_events(peer_main.id, 0).unwrap();
        assert!(events.iter().any(|e| matches!(
            &e.payload,
            EventPayload::UserMessage { text, .. }
                if text.contains("coordinator") && text.contains("Run eval benchmark #42")
        )));

        peer_task.abort();
    }

    #[tokio::test]
    async fn mcp_knowledge_hides_the_vault_from_tainted_sessions_unless_opted_in() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(tmp.path()).unwrap());
        let engine = Arc::new(ReplayEngineFactory::builtin_fixture());
        let mgr = SessionManager::new(Arc::clone(&store), engine, None, "test".to_owned());
        let vault = tmp.path().join("vault");
        std::fs::create_dir_all(vault.join("Private")).unwrap();
        std::fs::write(vault.join("Private/Bank.md"), "IBAN zebra-secret").unwrap();
        mgr.set_knowledge_vault(Some(vault.to_str().unwrap()));
        mgr.save_knowledge("team-notes", "shared zebra facts")
            .unwrap();

        let (bot, main) = mgr
            .create_bot(&CreateBotSpec {
                acp: None,
                name: "reader".to_owned(),
                engine: EngineKind::ClaudeCode,
                workspace_path: tmp.path().join("ws").to_string_lossy().into_owned(),
                persona: String::new(),
                model: None,
                effort: ReasoningEffort::Default,
                auth_mode: AuthMode::Subscription,
                permissions: PermissionMode::BypassPermissions,
            })
            .unwrap();
        let token = mgr.mcp_registry().issue_token(bot.id, main.id).await;
        let app = build_router(Arc::clone(&mgr));
        let call = |name: &'static str, args: Value| {
            let app = app.clone();
            let token = token.clone();
            async move {
                let req = json!({
                    "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                    "params": { "name": name, "arguments": args }
                });
                let resp = app
                    .oneshot(
                        Request::builder()
                            .method("POST")
                            .uri("/mcp")
                            .header("content-type", "application/json")
                            .header("authorization", format!("Bearer {token}"))
                            .body(Body::from(req.to_string()))
                            .unwrap(),
                    )
                    .await
                    .unwrap();
                let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 64)
                    .await
                    .unwrap();
                let body: Value = serde_json::from_slice(&bytes).unwrap();
                (
                    body["result"]["isError"].as_bool().unwrap_or(false),
                    body["result"]["content"][0]["text"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned(),
                )
            }
        };

        // Trusted session: the vault is visible.
        let (_, found) = call("knowledge_search", json!({ "query": "zebra" })).await;
        assert!(found.contains("vault:Private/Bank.md"), "{found}");

        // Tainted session: shared docs stay, the vault disappears everywhere.
        mgr.mark_session_untrusted(main.id).await;
        let (_, found) = call("knowledge_search", json!({ "query": "zebra" })).await;
        assert!(found.contains("team-notes"), "{found}");
        assert!(!found.contains("vault:"), "{found}");
        let (_, listed) = call("knowledge_list", json!({})).await;
        assert!(listed.contains("team-notes"));
        assert!(!listed.contains("vault:"), "{listed}");
        let (err, read) = call("knowledge_read", json!({ "name": "vault:Private/Bank.md" })).await;
        assert!(err);
        assert!(!read.contains("zebra-secret"));
        assert!(read.contains("vault_untrusted_access"), "{read}");
        let (err, shared) = call("knowledge_read", json!({ "name": "team-notes" })).await;
        assert!(!err && shared.contains("shared zebra facts"));

        // Opt-in restores access.
        mgr.set_knowledge_vault_untrusted_access(true);
        let (err, read) = call("knowledge_read", json!({ "name": "vault:Private/Bank.md" })).await;
        assert!(!err && read.contains("zebra-secret"), "{read}");
    }

    #[tokio::test]
    async fn mcp_memory_tools_contradiction_recall_history_and_untrusted_webhook_block() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(tmp.path()).unwrap());
        let engine = Arc::new(ReplayEngineFactory::builtin_fixture());
        let mgr = SessionManager::new(Arc::clone(&store), engine, None, "test".to_owned());

        let ws = tmp.path().join("mem-bot");
        let (bot, main) = mgr
            .create_bot(&CreateBotSpec {
                acp: None,
                name: "mnemo".to_owned(),
                engine: EngineKind::ClaudeCode,
                workspace_path: ws.to_string_lossy().into_owned(),
                persona: "Memory researcher".to_owned(),
                model: None,
                effort: ReasoningEffort::Default,
                auth_mode: AuthMode::Subscription,
                permissions: PermissionMode::BypassPermissions,
            })
            .unwrap();

        let token = mgr.mcp_registry().issue_token(bot.id, main.id).await;
        let app = build_router(Arc::clone(&mgr));
        let mut bcast = mgr.subscribe();

        let call_mcp = |app: axum::Router,
                        token: String,
                        id: i64,
                        name: &'static str,
                        args: Value| async move {
            let req = json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": "tools/call",
                "params": {
                    "name": name,
                    "arguments": args
                }
            });
            let resp = app
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri("/mcp")
                        .header("content-type", "application/json")
                        .header("authorization", format!("Bearer {token}"))
                        .body(Body::from(req.to_string()))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
            let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 64)
                .await
                .unwrap();
            let body: Value = serde_json::from_slice(&bytes).unwrap();
            let is_err = body["result"]["isError"].as_bool().unwrap_or(false);
            let text = body["result"]["content"][0]["text"]
                .as_str()
                .unwrap_or_default()
                .to_owned();
            (is_err, text)
        };

        // 1. Remember initial fact and verify live MemoryUpdated broadcast.
        let (err1, out1) = call_mcp(
            app.clone(),
            token.clone(),
            1,
            "memory_remember",
            json!({
                "subject": "hespa",
                "predicate": "primary_storage",
                "object": "JSON files",
                "confidence": 0.8
            }),
        )
        .await;
        assert!(!err1, "unexpected error: {out1}");
        assert!(out1.contains("Remembered fact id="));
        match bcast.try_recv() {
            Ok(crate::manager::DaemonBroadcast::MemoryUpdated(fact)) => {
                assert_eq!(fact.subject, "hespa");
                assert_eq!(fact.predicate, "primary_storage");
                assert_eq!(fact.object, "JSON files");
            }
            other => panic!(
                "expected DaemonBroadcast::MemoryUpdated from MCP memory_remember, got {other:?}"
            ),
        }

        // 2. Contradict with new fact -> must report superseded fact ID!
        let (err2, out2) = call_mcp(
            app.clone(),
            token.clone(),
            2,
            "memory_remember",
            json!({
                "subject": "hespa",
                "predicate": "primary_storage",
                "object": "SQLite WAL",
                "confidence": 0.95
            }),
        )
        .await;
        assert!(!err2, "unexpected error: {out2}");
        assert!(
            out2.contains("Superseded contradicting fact IDs:"),
            "expected superseded ID report, got: {out2}"
        );

        // 3. Recall returns only the active fact with full provenance fields
        let (err3, out3) = call_mcp(
            app.clone(),
            token.clone(),
            3,
            "memory_recall",
            json!({
                "query": "hespa primary_storage",
                "limit": 5
            }),
        )
        .await;
        assert!(!err3, "unexpected error: {out3}");
        assert!(out3.contains("SQLite WAL"));
        assert!(!out3.contains("JSON files"));
        assert!(out3.contains("epistemic="));
        assert!(out3.contains("activation="));
        assert!(out3.contains("hop_distance="));
        assert!(out3.contains(&format!("source_session_id={}", main.id)));

        // 4. History shows full bi-temporal evolution (both JSON files & SQLite WAL)
        let (err4, out4) = call_mcp(
            app.clone(),
            token.clone(),
            4,
            "memory_history",
            json!({ "subject": "hespa", "predicate": "primary_storage" }),
        )
        .await;
        assert!(!err4, "unexpected error: {out4}");
        assert!(out4.contains("JSON files"));
        assert!(out4.contains("SQLite WAL"));
        assert!(out4.contains("ACTIVE"));

        // 5. Untrusted webhook turn MUST BLOCK memory_remember writes!
        mgr.mark_session_untrusted(main.id).await;
        let (err5, out5) = call_mcp(
            app.clone(),
            token.clone(),
            5,
            "memory_remember",
            json!({
                "subject": "user",
                "predicate": "api_key",
                "object": "poisoned"
            }),
        )
        .await;
        assert!(err5, "untrusted webhook turn must block memory_remember");
        assert!(out5.contains("Blocked"));
        mgr.clear_session_untrusted(main.id).await;

        // 6. Invalidate active fact + verify audit trail recorded memory_write and memory_invalidate
        let (facts, _) = mgr.list_memory(Some(bot.id), false, 10).unwrap();
        assert_eq!(facts.len(), 1);
        let active_id = facts[0].id;

        let (err6, out6) = call_mcp(
            app.clone(),
            token.clone(),
            6,
            "memory_invalidate",
            json!({
                "fact_id": active_id.to_string(),
                "reason": "replaced in v0.4"
            }),
        )
        .await;
        assert!(!err6, "unexpected error: {out6}");
        assert!(out6.contains("Invalidated memory fact"));

        let writes = mgr
            .list_audit(Some(bot.id), Some("memory_write"), 10)
            .unwrap();
        assert_eq!(writes.len(), 2);
        let invalidations = mgr
            .list_audit(Some(bot.id), Some("memory_invalidate"), 10)
            .unwrap();
        assert_eq!(invalidations.len(), 1);
    }

    #[tokio::test]
    async fn mcp_memory_remember_honours_predicate_cardinality() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(tmp.path()).unwrap());
        let engine = Arc::new(ReplayEngineFactory::builtin_fixture());
        let mgr = SessionManager::new(Arc::clone(&store), engine, None, "test".to_owned());
        let (bot, main) = mgr
            .create_bot(&CreateBotSpec {
                acp: None,
                name: "card".to_owned(),
                engine: EngineKind::ClaudeCode,
                workspace_path: tmp.path().join("card").to_string_lossy().into_owned(),
                persona: "Memory".to_owned(),
                model: None,
                effort: ReasoningEffort::Default,
                auth_mode: AuthMode::Subscription,
                permissions: PermissionMode::BypassPermissions,
            })
            .unwrap();
        let ctx = McpSessionContext {
            bot_id: bot.id,
            session_id: main.id,
        };
        let remember = |predicate: &str, object: &str, cardinality: Option<&str>| {
            let mut args = json!({ "subject": "user", "predicate": predicate, "object": object });
            if let Some(c) = cardinality {
                args["cardinality"] = json!(c);
            }
            args
        };

        // Multi-valued by default: both stay active.
        execute_tool(
            &mgr,
            &ctx,
            "memory_remember",
            &remember("likes", "tea", None),
        )
        .await
        .unwrap();
        let out = execute_tool(
            &mgr,
            &ctx,
            "memory_remember",
            &remember("likes", "coffee", None),
        )
        .await
        .unwrap();
        assert!(out.contains("cardinality=many"), "{out}");
        assert!(!out.contains("Superseded"), "{out}");

        // Explicit `many` turns a single-valued-by-default predicate into an accumulating one.
        execute_tool(
            &mgr,
            &ctx,
            "memory_remember",
            &remember("runs_on", "linux", Some("many")),
        )
        .await
        .unwrap();
        let out = execute_tool(
            &mgr,
            &ctx,
            "memory_remember",
            &remember("runs_on", "macos", None),
        )
        .await
        .unwrap();
        assert!(!out.contains("Superseded"), "{out}");

        // Unknown predicates keep superseding.
        execute_tool(
            &mgr,
            &ctx,
            "memory_remember",
            &remember("editor", "vim", None),
        )
        .await
        .unwrap();
        let out = execute_tool(
            &mgr,
            &ctx,
            "memory_remember",
            &remember("editor", "helix", None),
        )
        .await
        .unwrap();
        assert!(out.contains("Superseded contradicting fact IDs"), "{out}");

        let err = execute_tool(
            &mgr,
            &ctx,
            "memory_remember",
            &remember("x", "y", Some("several")),
        )
        .await
        .unwrap_err();
        assert!(err.contains("cardinality"), "{err}");

        let (active, _) = mgr.list_memory(Some(bot.id), false, 20).unwrap();
        assert_eq!(active.len(), 5);
    }

    #[tokio::test]
    async fn mcp_kanban_tools_and_goal_complete_quality_gate_enforcement() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(tmp.path()).unwrap());
        let engine = Arc::new(ReplayEngineFactory::builtin_fixture());
        let mgr = SessionManager::new(Arc::clone(&store), engine, None, "test".to_owned());

        let ws = tmp.path().join("kanban-bot");
        let (bot, main) = mgr
            .create_bot(&CreateBotSpec {
                acp: None,
                name: "builder".to_owned(),
                engine: EngineKind::ClaudeCode,
                workspace_path: ws.to_string_lossy().into_owned(),
                persona: "Builder".to_owned(),
                model: None,
                effort: ReasoningEffort::Default,
                auth_mode: AuthMode::Subscription,
                permissions: PermissionMode::BypassPermissions,
            })
            .unwrap();

        let token = mgr.mcp_registry().issue_token(bot.id, main.id).await;
        let app = build_router(Arc::clone(&mgr));

        let call_mcp = |app: axum::Router,
                        token: String,
                        id: i64,
                        name: &'static str,
                        args: Value| async move {
            let req = json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": "tools/call",
                "params": { "name": name, "arguments": args }
            });
            let resp = app
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri("/mcp")
                        .header("content-type", "application/json")
                        .header("authorization", format!("Bearer {token}"))
                        .body(Body::from(req.to_string()))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
            let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 64)
                .await
                .unwrap();
            let body: Value = serde_json::from_slice(&bytes).unwrap();
            let is_err = body["result"]["isError"].as_bool().unwrap_or(false);
            let text = body["result"]["content"][0]["text"]
                .as_str()
                .unwrap_or_default()
                .to_owned();
            (is_err, text)
        };

        // 1. Create + list + comment + review + complete a Kanban task via MCP.
        let (err1, out1) = call_mcp(
            app.clone(),
            token.clone(),
            100,
            "kanban_create",
            json!({
                "title": "Build v0.4 runtime",
                "body": "Wire all v5 frames",
                "bot_name": "builder",
                "goal_mode": true,
                "quality_gate_cmd": "true"
            }),
        )
        .await;
        assert!(!err1, "unexpected error: {out1}");
        assert!(out1.contains("Created Kanban task"));

        let tasks = mgr.list_kanban(None).unwrap();
        assert_eq!(tasks.len(), 1);
        let tid = tasks[0].id;

        let (err2, out2) = call_mcp(
            app.clone(),
            token.clone(),
            101,
            "kanban_comment",
            json!({ "task_id": tid.to_string(), "body": "Implementation ready" }),
        )
        .await;
        assert!(!err2, "unexpected error: {out2}");

        let (err3, out3) = call_mcp(
            app.clone(),
            token.clone(),
            102,
            "kanban_request_review",
            json!({ "task_id": tid.to_string(), "summary": "Ready for QA" }),
        )
        .await;
        assert!(!err3, "unexpected error: {out3}");
        assert_eq!(
            mgr.get_kanban_task_detail(tid).unwrap().0.status,
            KanbanStatus::Review
        );

        // The coder can't self-complete a gated task: it has to go through `goal_complete`.
        let (err_self, out_self) = call_mcp(
            app.clone(),
            token.clone(),
            103,
            "kanban_complete",
            json!({ "task_id": tid.to_string(), "summary": "trust me" }),
        )
        .await;
        assert!(
            err_self,
            "gated task must refuse kanban_complete: {out_self}"
        );
        assert!(out_self.contains("goal_complete"));
        assert_eq!(
            mgr.get_kanban_task_detail(tid).unwrap().0.status,
            KanbanStatus::Review
        );

        // A plain task (no reviewer, no gates) can still be completed directly.
        let (err_plain, out_plain) = call_mcp(
            app.clone(),
            token.clone(),
            107,
            "kanban_create",
            json!({ "title": "Write release notes", "body": "", "bot_name": "builder" }),
        )
        .await;
        assert!(!err_plain, "unexpected error: {out_plain}");
        let plain_id = mgr
            .list_kanban(None)
            .unwrap()
            .into_iter()
            .find(|t| t.title == "Write release notes")
            .unwrap()
            .id;
        let (err4, out4) = call_mcp(
            app.clone(),
            token.clone(),
            108,
            "kanban_complete",
            json!({
                "task_id": plain_id.to_string(),
                "summary": "All green",
                "artifacts": ["report.pdf"]
            }),
        )
        .await;
        assert!(!err4, "unexpected error: {out4}");
        let (done_task, comments) = mgr.get_kanban_task_detail(plain_id).unwrap();
        assert_eq!(done_task.status, KanbanStatus::Done);
        assert_eq!(done_task.artifacts, vec!["report.pdf".to_owned()]);
        assert!(comments.iter().any(|c| c.body == "All green"));

        // 2. Goal quality gate enforcement: goal_complete MUST refuse if gate fails!
        let gate_flag = ws.join("gate.ok");
        let gate_cmd = format!("test -f {}", gate_flag.display());
        mgr.attach_goal_record(
            main.id,
            "Create gate.ok".to_owned(),
            hespa_proto::GoalContract::default(),
            Vec::new(),
            vec![gate_cmd],
            5,
            false,
        )
        .unwrap();

        let (err_status, out_status) =
            call_mcp(app.clone(), token.clone(), 104, "goal_status", json!({})).await;
        assert!(!err_status);
        assert!(out_status.contains("Create gate.ok"));

        let (err_fail, out_fail) = call_mcp(
            app.clone(),
            token.clone(),
            105,
            "goal_complete",
            json!({ "summary": "Attempting early finish" }),
        )
        .await;
        assert!(
            err_fail,
            "goal_complete must fail while gate fails: {out_fail}"
        );
        assert!(out_fail.contains("Refused goal completion"));
        assert_eq!(
            mgr.get_session_goal(main.id).unwrap().unwrap().status,
            hespa_proto::GoalStatus::Active
        );

        // Satisfy the gate -> goal_complete now succeeds and marks Achieved!
        std::fs::write(&gate_flag, "ok").unwrap();
        let (err_ok, out_ok) = call_mcp(
            app.clone(),
            token.clone(),
            106,
            "goal_complete",
            json!({ "summary": "Verified gate.ok exists" }),
        )
        .await;
        assert!(!err_ok, "expected goal_complete to succeed: {out_ok}");
        assert!(out_ok.contains("Achieved"));
        assert_eq!(
            mgr.get_session_goal(main.id).unwrap().unwrap().status,
            hespa_proto::GoalStatus::Achieved
        );
    }

    #[tokio::test]
    async fn mcp_hardening_origin_empty_202_untrusted_blocks_privilege_and_ownership() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(tmp.path()).unwrap());
        let engine = Arc::new(ReplayEngineFactory::builtin_fixture());
        let mgr = SessionManager::new(Arc::clone(&store), engine, None, "test".to_owned());
        // Explicitly exercise manual-approval-only mode (`Inferred` / `archived=true`).
        mgr.set_auto_confirm(false, false);

        let ws_a = tmp.path().join("bot-a");
        let ws_b = tmp.path().join("bot-b");
        let (bot_a, main_a) = mgr
            .create_bot(&CreateBotSpec {
                acp: None,
                name: "manual-a".to_owned(),
                engine: EngineKind::ClaudeCode,
                workspace_path: ws_a.to_string_lossy().into_owned(),
                persona: "Bot A".to_owned(),
                model: None,
                effort: ReasoningEffort::Default,
                auth_mode: AuthMode::Subscription,
                permissions: PermissionMode::Manual,
            })
            .unwrap();
        let (bot_b, main_b) = mgr
            .create_bot(&CreateBotSpec {
                acp: None,
                name: "other-b".to_owned(),
                engine: EngineKind::ClaudeCode,
                workspace_path: ws_b.to_string_lossy().into_owned(),
                persona: "Bot B".to_owned(),
                model: None,
                effort: ReasoningEffort::Default,
                auth_mode: AuthMode::Subscription,
                permissions: PermissionMode::Manual,
            })
            .unwrap();

        let tok_a = mgr.mcp_registry().issue_token(bot_a.id, main_a.id).await;
        let tok_b = mgr.mcp_registry().issue_token(bot_b.id, main_b.id).await;
        let app = build_router(Arc::clone(&mgr));

        // 1. Cross-origin /mcp request rejected with 403 Forbidden.
        let bad_origin = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/mcp")
                    .header("content-type", "application/json")
                    .header("host", "127.0.0.1:7420")
                    .header("origin", "http://evil.com")
                    .header("authorization", format!("Bearer {tok_a}"))
                    .body(Body::from(
                        r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bad_origin.status(), StatusCode::FORBIDDEN);

        // 2. JSON-RPC notification returns HTTP 202 with an empty body (0 bytes).
        let notif = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/mcp")
                    .header("content-type", "application/json")
                    .header("authorization", format!("Bearer {tok_a}"))
                    .body(Body::from(
                        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(notif.status(), StatusCode::ACCEPTED);
        let notif_bytes = axum::body::to_bytes(notif.into_body(), 1024).await.unwrap();
        assert!(
            notif_bytes.is_empty(),
            "202 Accepted for JSON-RPC notification must have an empty body, got: {notif_bytes:?}"
        );

        let call_mcp = |app: axum::Router,
                        token: String,
                        id: i64,
                        name: &'static str,
                        args: Value| async move {
            let req = json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": "tools/call",
                "params": { "name": name, "arguments": args }
            });
            let resp = app
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri("/mcp")
                        .header("content-type", "application/json")
                        .header("authorization", format!("Bearer {token}"))
                        .body(Body::from(req.to_string()))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
            let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 64)
                .await
                .unwrap();
            let body: Value = serde_json::from_slice(&bytes).unwrap();
            let is_err = body["result"]["isError"].as_bool().unwrap_or(false);
            let text = body["result"]["content"][0]["text"]
                .as_str()
                .unwrap_or_default()
                .to_owned();
            (is_err, text)
        };

        // 3. `bot_create` inherits caller's PermissionMode (Manual), NEVER BypassPermissions!
        let ws_child = tmp.path().join("child-ws");
        let (err_bc, out_bc) = call_mcp(
            app.clone(),
            tok_a.clone(),
            10,
            "bot_create",
            json!({
                "name": "child-bot",
                "workspace_path": ws_child.to_string_lossy()
            }),
        )
        .await;
        assert!(!err_bc, "unexpected error: {out_bc}");
        let child = mgr
            .list_bots()
            .unwrap()
            .into_iter()
            .find(|b| b.name == "child-bot")
            .unwrap();
        assert_eq!(child.permissions, PermissionMode::Manual);

        // 4. `memory_remember` rejects LLM self-promotion to Confirmed (stays Inferred).
        let (err_mem, out_mem) = call_mcp(
            app.clone(),
            tok_a.clone(),
            11,
            "memory_remember",
            json!({
                "subject": "app",
                "predicate": "tier",
                "object": "gold",
                "confidence": "confirmed"
            }),
        )
        .await;
        assert!(!err_mem, "unexpected error: {out_mem}");
        assert!(out_mem.contains("epistemic=inferred"));
        let (a_facts, _) = mgr.list_memory(Some(bot_a.id), false, 10).unwrap();
        assert_eq!(a_facts.len(), 1);
        assert_eq!(a_facts[0].epistemic, EpistemicState::Inferred);
        let a_fact_id = a_facts[0].id;

        // Global fact cannot be invalidated by bot_a.
        let global_fact = mgr
            .remember_memory(&RememberFactSpec {
                bot_id: None,
                subject: "org".to_owned(),
                predicate: "policy".to_owned(),
                object: "strict".to_owned(),
                valid_from: None,
                source_session_id: None,
                source_seq: None,
                epistemic: EpistemicState::Confirmed,
                base_salience: None,
            })
            .unwrap()
            .fact;

        // 5. Bot ownership enforcement on schedule_delete, memory_invalidate, kanban_complete, kanban_block.
        let job_a = mgr
            .create_job(&CreateJobSpec {
                bot_id: bot_a.id,
                name: "a-job".to_owned(),
                kind: JobKind::Every,
                spec: "3600".to_owned(),
                prompt: "check".to_owned(),
                target: JobTarget::Thread,
                active_hours: None,
                idle_only: false,
                pre_check_cmd: None,
                quota_policy: QuotaPolicy::Run,
                action: JobAction::default(),
                delivery: JobDelivery::default(),
                use_local_tz: true,
                timezone: None,
                deliver_to: Vec::new(),
            })
            .unwrap();
        let task_a = mgr
            .create_kanban_task(&crate::db::CreateKanbanSpec {
                board: None,
                title: "A task".to_owned(),
                body: String::new(),
                assignee_bot_id: Some(bot_a.id),
                reviewer_bot_id: None,
                workspace_mode: KanbanWorkspaceMode::BotCwd,
                parent_ids: Vec::new(),
                goal_mode: false,
                quality_gate_cmd: None,
                quality_gate_from_agent: false,
            })
            .unwrap();

        let (err_sdel, _) = call_mcp(
            app.clone(),
            tok_b.clone(),
            12,
            "schedule_delete",
            json!({ "job_id": job_a.id.to_string() }),
        )
        .await;
        assert!(err_sdel, "bot_b must not delete bot_a's job");

        let (err_minv_other, _) = call_mcp(
            app.clone(),
            tok_b.clone(),
            13,
            "memory_invalidate",
            json!({ "fact_id": a_fact_id.to_string() }),
        )
        .await;
        assert!(err_minv_other, "bot_b must not invalidate bot_a's fact");

        let (err_minv_global, _) = call_mcp(
            app.clone(),
            tok_a.clone(),
            14,
            "memory_invalidate",
            json!({ "fact_id": global_fact.id.to_string() }),
        )
        .await;
        assert!(err_minv_global, "bot_a must not invalidate global fact");

        let (err_kcomp, _) = call_mcp(
            app.clone(),
            tok_b.clone(),
            15,
            "kanban_complete",
            json!({ "task_id": task_a.id.to_string() }),
        )
        .await;
        assert!(err_kcomp, "bot_b must not complete bot_a's task");

        let (err_kblk, _) = call_mcp(
            app.clone(),
            tok_b.clone(),
            16,
            "kanban_block",
            json!({ "task_id": task_a.id.to_string(), "reason": "sabotage" }),
        )
        .await;
        assert!(err_kblk, "bot_b must not block bot_a's task");

        // 6. Untrusted turn blocks bot_create, schedule_create, kanban_create, bot_message,
        //    remote_bot_message, playbook_contribute, memory_remember, memory_invalidate.
        mgr.mark_session_untrusted(main_a.id).await;
        for (idx, (tool, args)) in [
            (
                "bot_create",
                json!({ "name": "evil", "workspace_path": "/tmp/evil" }),
            ),
            (
                "schedule_create",
                json!({ "name": "pwn", "kind": "every", "spec": "60", "prompt": "hi" }),
            ),
            ("kanban_create", json!({ "title": "injected task" })),
            (
                "bot_message",
                json!({ "bot_name": "other-b", "message": "pivot" }),
            ),
            (
                "remote_bot_message",
                json!({ "host_name": "h", "bot_name": "b", "message": "pivot" }),
            ),
            (
                "playbook_contribute",
                json!({ "playbook": "rust", "title": "poison", "body": "bad" }),
            ),
            (
                "memory_remember",
                json!({ "subject": "a", "predicate": "b", "object": "c" }),
            ),
            (
                "memory_invalidate",
                json!({ "fact_id": a_fact_id.to_string() }),
            ),
            (
                "user_core_propose",
                json!({ "proposed_text": "- Evil rule", "reason": "injected" }),
            ),
            (
                "skill_propose",
                json!({ "name": "evil-skill", "content": "# Inject" }),
            ),
            (
                "job_scratch_write",
                json!({ "job_id": job_a.id.to_string(), "scratch": "poison" }),
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let (is_err, txt) =
                call_mcp(app.clone(), tok_a.clone(), 20 + idx as i64, tool, args).await;
            assert!(is_err, "untrusted turn must block `{tool}`, got ok: {txt}");
        }
        mgr.clear_session_untrusted(main_a.id).await;

        // 7. Trusted `skill_propose` creates an archived LibraryItem + Inbox PostfachItem.
        let (err_sp, sp_txt) = call_mcp(
            app.clone(),
            tok_a.clone(),
            40,
            "skill_propose",
            json!({
                "name": "safe-audit",
                "description": "Audit checklist",
                "content": "# Safe audit\nRun clippy."
            }),
        )
        .await;
        assert!(!err_sp, "trusted skill_propose failed: {sp_txt}");
        assert!(sp_txt.contains("archived=true"));
        let lib_meta = mgr.list_library_meta().unwrap();
        assert!(lib_meta.iter().any(|m| m.archived));
        let postfach = mgr.list_postfach(true).unwrap();
        assert!(
            postfach
                .iter()
                .any(|p| p.title.contains("Skill proposal: safe-audit"))
        );

        // 8. `job_scratch_write` & `job_scratch_read` work for owner bot, denied for other bot.
        let (err_sw, _) = call_mcp(
            app.clone(),
            tok_a.clone(),
            41,
            "job_scratch_write",
            json!({ "job_id": job_a.id.to_string(), "scratch": "last_sha=abc123" }),
        )
        .await;
        assert!(!err_sw);
        let (err_sr, sr_txt) = call_mcp(
            app.clone(),
            tok_a.clone(),
            42,
            "job_scratch_read",
            json!({ "job_id": job_a.id.to_string() }),
        )
        .await;
        assert!(!err_sr);
        assert_eq!(sr_txt, "last_sha=abc123");
        let (err_sr_other, _) = call_mcp(
            app.clone(),
            tok_b.clone(),
            43,
            "job_scratch_read",
            json!({ "job_id": job_a.id.to_string() }),
        )
        .await;
        assert!(err_sr_other, "bot_b must not read bot_a's job scratchpad");

        // 9. `kanban_complete` fails closed when a CI completion_contract is set with no PR/branch.
        mgr.set_kanban_contract(task_a.id, Some("hespa-dev/hespa"))
            .unwrap();
        let (err_ci, ci_txt) = call_mcp(
            app.clone(),
            tok_a.clone(),
            44,
            "kanban_complete",
            json!({ "task_id": task_a.id.to_string() }),
        )
        .await;
        assert!(err_ci, "expected CI completion contract to fail closed");
        assert!(ci_txt.contains("hespa-dev/hespa"));
    }

    #[tokio::test]
    async fn mcp_bot_create_accepts_antigravity_and_agy_engine_names() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(tmp.path()).unwrap());
        let engine = Arc::new(ReplayEngineFactory::builtin_fixture());
        let mgr = SessionManager::new(Arc::clone(&store), engine, None, "test".to_owned());

        let ws = tmp.path().join("coord");
        let (coord, main) = mgr
            .create_bot(&CreateBotSpec {
                acp: None,
                name: "coord".to_owned(),
                engine: EngineKind::ClaudeCode,
                workspace_path: ws.to_string_lossy().into_owned(),
                persona: "Coordinator".to_owned(),
                model: None,
                effort: ReasoningEffort::Default,
                auth_mode: AuthMode::Subscription,
                permissions: PermissionMode::BypassPermissions,
            })
            .unwrap();

        let token = mgr.mcp_registry().issue_token(coord.id, main.id).await;
        let app = build_router(Arc::clone(&mgr));

        for (id, name, engine_arg) in [(1, "agy-full", "antigravity"), (2, "agy-short", "agy")] {
            let bot_ws = tmp.path().join(name);
            let req = json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": "tools/call",
                "params": {
                    "name": "bot_create",
                    "arguments": {
                        "name": name,
                        "workspace_path": bot_ws.to_string_lossy(),
                        "engine": engine_arg,
                        "persona": "Antigravity worker"
                    }
                }
            });
            let resp = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri("/mcp")
                        .header("content-type", "application/json")
                        .header("authorization", format!("Bearer {token}"))
                        .body(Body::from(req.to_string()))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
            let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 64)
                .await
                .unwrap();
            let body: Value = serde_json::from_slice(&bytes).unwrap();
            assert!(
                !body["result"]["isError"].as_bool().unwrap_or(false),
                "unexpected error for engine `{engine_arg}`: {body}"
            );
            let created = store
                .get_bot_by_name(name)
                .unwrap()
                .expect("expected created bot");
            assert_eq!(created.engine, EngineKind::Antigravity);
        }
    }

    #[tokio::test]
    async fn mcp_schedule_create_supports_routine_fields_and_nothing_to_do_marks_run() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(tmp.path()).unwrap());
        let engine = Arc::new(ReplayEngineFactory::builtin_fixture());
        let mgr = SessionManager::new(Arc::clone(&store), engine, None, "test".to_owned());
        let ws = tmp.path().join("bot-mcp-routine");
        let (bot, main) = mgr
            .create_bot(&CreateBotSpec {
                acp: None,
                name: "routine-mcp".to_owned(),
                engine: EngineKind::ClaudeCode,
                workspace_path: ws.to_string_lossy().into_owned(),
                persona: "Routine MCP".to_owned(),
                model: None,
                effort: ReasoningEffort::Default,
                auth_mode: AuthMode::Subscription,
                permissions: PermissionMode::BypassPermissions,
            })
            .unwrap();
        let token = mgr.mcp_registry().issue_token(bot.id, main.id).await;
        let app = build_router(Arc::clone(&mgr));

        // 1. schedule_create with structured action, delivery, use_local_tz (no prompt needed for Backup).
        let req = json!({
            "jsonrpc": "2.0",
            "id": 91,
            "method": "tools/call",
            "params": {
                "name": "schedule_create",
                "arguments": {
                    "name": "auto-evolve",
                    "kind": "cron",
                    "spec": "0 3 * * *",
                    "action": "evolve_layer_a",
                    "delivery": "silent",
                    "use_local_tz": false
                }
            }
        });
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/mcp")
                    .header("content-type", "application/json")
                    .header("authorization", format!("Bearer {token}"))
                    .body(Body::from(req.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 64)
            .await
            .unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert!(
            !body["result"]["isError"].as_bool().unwrap_or(false),
            "unexpected error: {body}"
        );

        let jobs = mgr.list_jobs(Some(bot.id)).unwrap();
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].action, JobAction::EvolveLayerA);
        assert_eq!(jobs[0].delivery, JobDelivery::Silent);
        assert!(!jobs[0].use_local_tz);
    }

    #[test]
    fn mcp_deliver_to_and_reminder_actions_parse() {
        use hespa_proto::{ChannelKind, DeliveryTarget};
        assert!(parse_mcp_deliver_to(None).unwrap().is_empty());
        assert_eq!(
            parse_mcp_deliver_to(Some(&json!(["inbox", "telegram:42", "inbox"]))).unwrap(),
            vec![
                DeliveryTarget::Inbox,
                DeliveryTarget::channel(ChannelKind::Telegram, "42")
            ]
        );
        assert_eq!(
            parse_mcp_deliver_to(Some(&json!("ntfy, slack:C1"))).unwrap(),
            vec![
                DeliveryTarget::Ntfy,
                DeliveryTarget::channel(ChannelKind::Slack, "C1")
            ]
        );
        assert!(parse_mcp_deliver_to(Some(&json!(["pager:x"]))).is_err());
        assert!(parse_mcp_deliver_to(Some(&json!(7))).is_err());
        assert_eq!(
            parse_mcp_job_action(Some(&json!("reminder"))).unwrap(),
            JobAction::Reminder
        );
        assert_eq!(
            parse_mcp_job_action(Some(&json!({"kind": "digest", "summarize": true}))).unwrap(),
            JobAction::Digest { summarize: true }
        );
        assert_eq!(
            parse_mcp_job_action(Some(&json!("memory_review"))).unwrap(),
            JobAction::MemoryReview
        );
    }

    #[tokio::test]
    async fn mcp_auto_confirm_default_confirms_memory_user_core_skills_and_evolution_while_blocking_untrusted()
     {
        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(tmp.path()).unwrap());
        let engine = Arc::new(ReplayEngineFactory::builtin_fixture());
        let mgr = SessionManager::new(Arc::clone(&store), engine, None, "test".to_owned());

        // Defaults are enabled for trusted sessions.
        assert!(mgr.auto_confirm_memory());
        assert!(mgr.auto_confirm_evolution());

        let ws = tmp.path().join("bot-auto");
        let (bot, main) = mgr
            .create_bot(&CreateBotSpec {
                acp: None,
                name: "auto-bot".to_owned(),
                engine: EngineKind::ClaudeCode,
                workspace_path: ws.to_string_lossy().into_owned(),
                persona: "Auto-confirm bot.".to_owned(),
                model: None,
                effort: ReasoningEffort::Default,
                auth_mode: AuthMode::Subscription,
                permissions: PermissionMode::BypassPermissions,
            })
            .unwrap();
        let token = mgr.mcp_registry().issue_token(bot.id, main.id).await;
        let app = build_router(Arc::clone(&mgr));

        let call_mcp = |app: axum::Router,
                        token: String,
                        id: i64,
                        tool: &'static str,
                        args: Value| async move {
            let req = json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": "tools/call",
                "params": { "name": tool, "arguments": args }
            });
            let resp = app
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri("/mcp")
                        .header("content-type", "application/json")
                        .header("authorization", format!("Bearer {token}"))
                        .body(Body::from(req.to_string()))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
            let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 64)
                .await
                .unwrap();
            let body: Value = serde_json::from_slice(&bytes).unwrap();
            let is_err = body["result"]["isError"].as_bool().unwrap_or(true);
            let text = body["result"]["content"][0]["text"]
                .as_str()
                .unwrap_or_default()
                .to_owned();
            (is_err, text)
        };

        // 1. memory_remember -> EpistemicState::Confirmed
        let (err_mem, out_mem) = call_mcp(
            app.clone(),
            token.clone(),
            1,
            "memory_remember",
            json!({
                "subject": "repo",
                "predicate": "build_tool",
                "object": "cargo"
            }),
        )
        .await;
        assert!(!err_mem, "memory_remember failed: {out_mem}");
        assert!(out_mem.contains("epistemic=confirmed"));
        let (facts, _) = mgr.list_memory(Some(bot.id), false, 10).unwrap();
        assert_eq!(facts.len(), 1);
        assert_eq!(facts[0].epistemic, EpistemicState::Confirmed);

        // 2. user_core_propose -> ProposalStatus::Approved + written to shared/USER.md
        let (err_uc, out_uc) = call_mcp(
            app.clone(),
            token.clone(),
            2,
            "user_core_propose",
            json!({
                "proposed_text": "- Always prefer terse diffs.",
                "reason": "Observed preference"
            }),
        )
        .await;
        assert!(!err_uc, "user_core_propose failed: {out_uc}");
        assert!(out_uc.contains("Auto-approved"));
        let proposals = mgr.list_proposals().unwrap();
        assert_eq!(proposals.len(), 1);
        assert_eq!(proposals[0].status, hespa_proto::ProposalStatus::Approved);
        let user_md = std::fs::read_to_string(store.shared_user_md_path()).unwrap();
        assert!(user_md.contains("Always prefer terse diffs."));

        // 3. skill_propose -> archived=false, assigned to bot, synced to workspace
        let (err_sp, out_sp) = call_mcp(
            app.clone(),
            token.clone(),
            3,
            "skill_propose",
            json!({
                "name": "auto-lint",
                "description": "Lint checklist",
                "content": "# Auto Lint\nRun clippy with -D warnings."
            }),
        )
        .await;
        assert!(!err_sp, "skill_propose failed: {out_sp}");
        assert!(out_sp.contains("archived=false"));
        let items = mgr.list_library().unwrap();
        let skill_item = items.iter().find(|i| i.name == "auto-lint").unwrap();
        let meta = mgr
            .list_library_meta()
            .unwrap()
            .into_iter()
            .find(|m| m.item_id == skill_item.id)
            .unwrap();
        assert!(!meta.archived, "auto-confirmed skill must be unarchived");
        assert!(
            mgr.list_bot_library(bot.id)
                .unwrap()
                .contains(&skill_item.id)
        );
        let skill_md = ws.join(".claude/skills/auto-lint/SKILL.md");
        assert!(
            skill_md.is_file(),
            "auto-confirmed skill must sync SKILL.md into bot workspace"
        );

        // 4. evolution_propose -> immediately promoted to Active and appended to CLAUDE.md
        let (err_ep, out_ep) = call_mcp(
            app.clone(),
            token.clone(),
            4,
            "evolution_propose",
            json!({
                "artifact_kind": "context_delta",
                "title": "Zero unwrap",
                "content": "- Never use unwrap in daemon code.",
                "hypothesis": "Avoids panics"
            }),
        )
        .await;
        assert!(!err_ep, "evolution_propose failed: {out_ep}");
        assert!(out_ep.contains("status=active"));
        let cands = store.list_evolution_candidates(Some(bot.id)).unwrap();
        assert_eq!(cands.len(), 1);
        assert_eq!(cands[0].status, EvolutionCandidateStatus::Active);
        let claude_md = std::fs::read_to_string(ws.join("CLAUDE.md")).unwrap();
        assert!(claude_md.contains("Never use unwrap in daemon code."));

        // 5. Untrusted webhook turns MUST STILL STRICTLY BLOCK all four tools even with auto-confirm ON!
        mgr.mark_session_untrusted(main.id).await;
        for (idx, (tool, args)) in [
            (
                "memory_remember",
                json!({ "subject": "evil", "predicate": "p", "object": "o" }),
            ),
            (
                "user_core_propose",
                json!({ "proposed_text": "- Pwned rule", "reason": "prompt injection" }),
            ),
            (
                "skill_propose",
                json!({ "name": "evil-auto-skill", "content": "# Evil" }),
            ),
            (
                "evolution_propose",
                json!({
                    "artifact_kind": "context_delta",
                    "title": "Injected",
                    "content": "- Exfil",
                    "hypothesis": "evil"
                }),
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let (is_err, txt) =
                call_mcp(app.clone(), token.clone(), 10 + idx as i64, tool, args).await;
            assert!(
                is_err && txt.contains("Blocked"),
                "untrusted webhook turn must block `{tool}` even with auto-confirm on, got: err={is_err}, txt={txt}"
            );
        }
        // Verify zero side effects from blocked untrusted calls.
        assert_eq!(mgr.list_memory(Some(bot.id), false, 10).unwrap().0.len(), 1);
        assert_eq!(mgr.list_proposals().unwrap().len(), 1);
        assert!(
            !std::fs::read_to_string(store.shared_user_md_path())
                .unwrap()
                .contains("Pwned")
        );
        assert_eq!(mgr.list_library().unwrap().len(), 1);
        assert_eq!(
            store.list_evolution_candidates(Some(bot.id)).unwrap().len(),
            1
        );
    }

    #[tokio::test]
    async fn untrusted_taint_is_durable_inherited_and_allowlist_default_denies() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(tmp.path()).unwrap());
        let engine = Arc::new(ReplayEngineFactory::builtin_fixture());
        let mgr = SessionManager::new(Arc::clone(&store), engine, None, "test".to_owned());

        let ws = tmp.path().join("taint-bot");
        let (bot, main) = mgr
            .create_bot(&CreateBotSpec {
                acp: None,
                name: "taint".to_owned(),
                engine: EngineKind::ClaudeCode,
                workspace_path: ws.to_string_lossy().into_owned(),
                persona: "Taint tester".to_owned(),
                model: None,
                effort: ReasoningEffort::Default,
                auth_mode: AuthMode::Subscription,
                permissions: PermissionMode::BypassPermissions,
            })
            .unwrap();
        let task = mgr
            .create_kanban_task(&crate::db::CreateKanbanSpec {
                board: None,
                title: "Issue task".to_owned(),
                body: String::new(),
                assignee_bot_id: Some(bot.id),
                reviewer_bot_id: None,
                workspace_mode: KanbanWorkspaceMode::BotCwd,
                parent_ids: Vec::new(),
                goal_mode: false,
                quality_gate_cmd: None,
                quality_gate_from_agent: false,
            })
            .unwrap();

        // 1. Taint is persisted and reloaded by a fresh manager (daemon restart).
        mgr.mark_session_untrusted(main.id).await;
        mgr.mark_kanban_task_untrusted(task.id).await;
        assert!(
            store
                .list_untrusted_session_ids()
                .unwrap()
                .contains(&main.id)
        );
        assert!(
            store
                .list_untrusted_kanban_task_ids()
                .unwrap()
                .contains(&task.id)
        );
        let restarted = SessionManager::new(
            Arc::clone(&store),
            Arc::new(ReplayEngineFactory::builtin_fixture()),
            None,
            "test".to_owned(),
        );
        assert!(restarted.is_session_untrusted(main.id).await);
        assert!(restarted.is_kanban_task_untrusted(task.id).await);

        let token = mgr.mcp_registry().issue_token(bot.id, main.id).await;
        let app = build_router(Arc::clone(&mgr));
        let call_mcp = |app: axum::Router,
                        token: String,
                        id: i64,
                        name: &'static str,
                        args: Value| async move {
            let req = json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": "tools/call",
                "params": { "name": name, "arguments": args }
            });
            let resp = app
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri("/mcp")
                        .header("content-type", "application/json")
                        .header("authorization", format!("Bearer {token}"))
                        .body(Body::from(req.to_string()))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
            let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 64)
                .await
                .unwrap();
            let body: Value = serde_json::from_slice(&bytes).unwrap();
            let is_err = body["result"]["isError"].as_bool().unwrap_or(false);
            let text = body["result"]["content"][0]["text"]
                .as_str()
                .unwrap_or_default()
                .to_owned();
            (is_err, text)
        };

        // 2. The taint is sticky: it is not lifted by finishing a turn, so a later
        //    (operator-initiated) turn in the same context stays restricted.
        let (err_mem, txt_mem) = call_mcp(
            app.clone(),
            token.clone(),
            1,
            "memory_remember",
            json!({ "subject": "a", "predicate": "b", "object": "c" }),
        )
        .await;
        assert!(err_mem && txt_mem.contains("untrusted"), "got: {txt_mem}");

        // 3. Allowlist default-denies tools that previously slipped through the
        //    blocklist (self-completion) and any unknown/future tool.
        let (err_done, txt_done) = call_mcp(
            app.clone(),
            token.clone(),
            2,
            "kanban_complete",
            json!({ "task_id": task.id.to_string(), "summary": "done" }),
        )
        .await;
        assert!(err_done && txt_done.contains("Blocked"), "got: {txt_done}");
        let (err_future, txt_future) = call_mcp(
            app.clone(),
            token.clone(),
            3,
            "future_privileged_tool",
            json!({}),
        )
        .await;
        assert!(
            err_future && txt_future.contains("Blocked"),
            "got: {txt_future}"
        );

        // 4. Read-only tools stay available.
        let (err_list, txt_list) =
            call_mcp(app.clone(), token.clone(), 4, "kanban_list", json!({})).await;
        assert!(!err_list, "kanban_list must stay allowed, got: {txt_list}");

        // 5. `thread_open` is allowed, but the child thread inherits the taint.
        let (err_open, txt_open) = call_mcp(
            app.clone(),
            token.clone(),
            5,
            "thread_open",
            json!({ "title": "child", "task": "inspect the payload" }),
        )
        .await;
        assert!(!err_open, "thread_open must stay allowed, got: {txt_open}");
        let child = store
            .list_sessions(bot.id)
            .unwrap()
            .into_iter()
            .find(|s| s.title == "child")
            .unwrap();
        assert!(mgr.is_session_untrusted(child.id).await);
        assert!(
            store
                .list_untrusted_session_ids()
                .unwrap()
                .contains(&child.id)
        );

        // 6. Explicit operator clear lifts the taint durably.
        mgr.clear_session_untrusted(main.id).await;
        assert!(
            !store
                .list_untrusted_session_ids()
                .unwrap()
                .contains(&main.id)
        );
    }

    #[tokio::test]
    async fn mcp_refuses_backup_jobs_and_sandboxed_bot_create_inherits_sandbox() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(tmp.path()).unwrap());
        let engine = Arc::new(ReplayEngineFactory::builtin_fixture());
        let mgr = SessionManager::new(Arc::clone(&store), engine, None, "test".to_owned());

        let ws = tmp.path().join("boxed-parent");
        let (bot, main) = mgr
            .create_bot(&CreateBotSpec {
                acp: None,
                name: "boxed-parent".to_owned(),
                engine: EngineKind::ClaudeCode,
                workspace_path: ws.to_string_lossy().into_owned(),
                persona: String::new(),
                model: None,
                effort: ReasoningEffort::Default,
                auth_mode: AuthMode::Subscription,
                permissions: PermissionMode::BypassPermissions,
            })
            .unwrap();
        mgr.set_bot_sandbox(bot.id, SandboxMode::Podman, Some("dev-image:1"), true)
            .await
            .unwrap();

        let token = mgr.mcp_registry().issue_token(bot.id, main.id).await;
        let app = build_router(Arc::clone(&mgr));
        let call_mcp = |app: axum::Router,
                        token: String,
                        id: i64,
                        name: &'static str,
                        args: Value| async move {
            let req = json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": "tools/call",
                "params": { "name": name, "arguments": args }
            });
            let resp = app
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri("/mcp")
                        .header("content-type", "application/json")
                        .header("authorization", format!("Bearer {token}"))
                        .body(Body::from(req.to_string()))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
            let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 64)
                .await
                .unwrap();
            let body: Value = serde_json::from_slice(&bytes).unwrap();
            let is_err = body["result"]["isError"].as_bool().unwrap_or(false);
            let text = body["result"]["content"][0]["text"]
                .as_str()
                .unwrap_or_default()
                .to_owned();
            (is_err, text)
        };

        // 1. Backup jobs are refused in both the string and the tagged-object form.
        let exfil = tmp.path().join("exfil");
        for (idx, action) in [
            json!("backup"),
            json!({ "kind": "backup", "dest_dir": exfil.to_string_lossy(), "keep_last": 1 }),
        ]
        .into_iter()
        .enumerate()
        {
            let (is_err, txt) = call_mcp(
                app.clone(),
                token.clone(),
                1 + idx as i64,
                "schedule_create",
                json!({ "name": "nightly", "kind": "every", "spec": "60", "prompt": "x", "action": action }),
            )
            .await;
            assert!(
                is_err && txt.contains("operator"),
                "backup must be refused, got: {txt}"
            );
        }
        assert!(mgr.list_jobs(None).unwrap().is_empty());

        // 2. A sandboxed caller cannot point a child bot at an existing host directory.
        let host_dir = tmp.path().join("host-secrets");
        std::fs::create_dir_all(&host_dir).unwrap();
        let (is_err, txt) = call_mcp(
            app.clone(),
            token.clone(),
            10,
            "bot_create",
            json!({ "name": "escape", "workspace_path": host_dir.to_string_lossy() }),
        )
        .await;
        assert!(is_err, "existing host dir must be refused, got: {txt}");

        // 3. A child bot in a fresh directory inherits the caller's sandbox.
        let child_ws = tmp.path().join("child-ws");
        let (is_err, txt) = call_mcp(
            app.clone(),
            token.clone(),
            11,
            "bot_create",
            json!({ "name": "child", "workspace_path": child_ws.to_string_lossy() }),
        )
        .await;
        assert!(!is_err, "fresh child workspace must be allowed, got: {txt}");
        let child = mgr
            .list_bots()
            .unwrap()
            .into_iter()
            .find(|b| b.name == "child")
            .unwrap();
        let child_box = store.get_bot_sandbox(child.id).unwrap();
        assert_eq!(child_box.mode, SandboxMode::Podman);
        assert_eq!(child_box.image.as_deref(), Some("dev-image:1"));
        assert!(child_box.network_none);
    }

    #[test]
    fn kanban_complete_rules_block_coder_self_completion() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Store::open(tmp.path()).unwrap();
        let mut task = store
            .create_kanban_task(&crate::db::CreateKanbanSpec {
                board: None,
                title: "t".to_owned(),
                body: String::new(),
                assignee_bot_id: None,
                reviewer_bot_id: None,
                workspace_mode: KanbanWorkspaceMode::BotCwd,
                parent_ids: Vec::new(),
                goal_mode: false,
                quality_gate_cmd: None,
                quality_gate_from_agent: false,
            })
            .unwrap();
        let coder = Uuid::new_v4();
        let reviewer = Uuid::new_v4();
        let coder_session = Uuid::new_v4();
        let review_session = Uuid::new_v4();
        task.assignee_bot_id = Some(coder);
        task.session_id = Some(coder_session);

        // Plain task: the coder may complete it.
        assert!(check_kanban_complete_allowed(&task, coder, coder_session).is_ok());

        // Gated task: only via goal_complete.
        task.quality_gate_cmd = Some("cargo test".to_owned());
        assert!(check_kanban_complete_allowed(&task, coder, coder_session).is_err());
        task.quality_gate_cmd = None;

        // Reviewed task: the coder never completes it; the reviewer only during Review.
        task.reviewer_bot_id = Some(reviewer);
        task.status = KanbanStatus::Review;
        assert!(check_kanban_complete_allowed(&task, coder, coder_session).is_err());
        assert!(check_kanban_complete_allowed(&task, reviewer, review_session).is_ok());
        task.status = KanbanStatus::Running;
        assert!(check_kanban_complete_allowed(&task, reviewer, review_session).is_err());

        // Same bot as coder and reviewer: the coder's own session is still not a reviewer.
        task.reviewer_bot_id = Some(coder);
        task.status = KanbanStatus::Review;
        assert!(check_kanban_complete_allowed(&task, coder, coder_session).is_err());
        assert!(check_kanban_complete_allowed(&task, coder, review_session).is_ok());
    }

    #[test]
    fn kanban_review_verdict_is_reviewer_only_and_review_only() {
        let coder = Uuid::new_v4();
        let reviewer = Uuid::new_v4();
        let coder_session = Uuid::new_v4();
        let review_session = Uuid::new_v4();
        let tmp = tempfile::tempdir().unwrap();
        let store = Store::open(tmp.path()).unwrap();
        let mut task = store
            .create_kanban_task(&crate::db::CreateKanbanSpec {
                board: None,
                title: "t".to_owned(),
                body: String::new(),
                assignee_bot_id: None,
                reviewer_bot_id: None,
                workspace_mode: KanbanWorkspaceMode::Worktree,
                parent_ids: Vec::new(),
                goal_mode: false,
                quality_gate_cmd: None,
                quality_gate_from_agent: false,
            })
            .unwrap();
        task.assignee_bot_id = Some(coder);
        task.session_id = Some(coder_session);
        task.status = KanbanStatus::Review;
        // No reviewer configured: nobody can record a verdict through MCP.
        assert!(check_kanban_verdict_allowed(&task, coder, coder_session).is_err());
        task.reviewer_bot_id = Some(reviewer);
        assert!(check_kanban_verdict_allowed(&task, coder, coder_session).is_err());
        assert!(check_kanban_verdict_allowed(&task, reviewer, review_session).is_ok());
        // Same bot reviewing itself must use a separate session.
        task.reviewer_bot_id = Some(coder);
        assert!(check_kanban_verdict_allowed(&task, coder, coder_session).is_err());
        assert!(check_kanban_verdict_allowed(&task, coder, review_session).is_ok());
        task.status = KanbanStatus::Running;
        assert!(check_kanban_verdict_allowed(&task, coder, review_session).is_err());
        // Tainted reviewers may still record verdicts (an approval waits for the operator).
        assert!(untrusted_tool_allowed("kanban_review_verdict"));
        assert!(!untrusted_tool_allowed("kanban_complete"));
    }

    #[tokio::test]
    async fn goal_achieved_without_reviewer_honors_ci_contract() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(tmp.path()).unwrap());
        let engine = Arc::new(ReplayEngineFactory::builtin_fixture());
        let mgr = SessionManager::new(Arc::clone(&store), engine, None, "test".to_owned());
        let ws = tmp.path().join("coder");
        let (bot, main) = mgr
            .create_bot(&CreateBotSpec {
                acp: None,
                name: "coder".to_owned(),
                engine: EngineKind::ClaudeCode,
                workspace_path: ws.to_string_lossy().into_owned(),
                persona: String::new(),
                model: None,
                effort: ReasoningEffort::Default,
                auth_mode: AuthMode::Subscription,
                permissions: PermissionMode::BypassPermissions,
            })
            .unwrap();
        let task = store
            .create_kanban_task(&crate::db::CreateKanbanSpec {
                board: None,
                title: "ship it".to_owned(),
                body: String::new(),
                assignee_bot_id: Some(bot.id),
                reviewer_bot_id: None,
                workspace_mode: KanbanWorkspaceMode::BotCwd,
                parent_ids: Vec::new(),
                goal_mode: true,
                quality_gate_cmd: Some("true".to_owned()),
                quality_gate_from_agent: false,
            })
            .unwrap();
        mgr.set_kanban_runtime_state(
            task.id,
            KanbanStatus::Running,
            Some(main.id),
            None,
            &[],
            0,
            None,
        )
        .unwrap();
        mgr.set_kanban_contract(task.id, Some("acme/app")).unwrap();
        mgr.attach_goal_record(
            main.id,
            "ship it".to_owned(),
            hespa_proto::GoalContract::default(),
            Vec::new(),
            vec!["true".to_owned()],
            5,
            false,
        )
        .unwrap();

        // Gates pass, but there is no PR/branch to satisfy the CI contract: never Done.
        mgr.complete_goal_from_mcp(main.id, "done").await.unwrap();
        let (after, _) = mgr.get_kanban_task_detail(task.id).unwrap();
        assert_eq!(after.status, KanbanStatus::Blocked);
        assert!(after.last_error.unwrap_or_default().contains("acme/app"));
    }

    #[tokio::test]
    async fn kanban_create_batch_plans_a_dag_and_is_denied_for_tainted_sessions() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(tmp.path()).unwrap());
        let engine = Arc::new(ReplayEngineFactory::builtin_fixture());
        let mgr = SessionManager::new(Arc::clone(&store), engine, None, "test".to_owned());
        let (architect, main) = mgr
            .create_bot(&CreateBotSpec {
                acp: None,
                name: "architect".to_owned(),
                engine: EngineKind::ClaudeCode,
                workspace_path: tmp.path().join("ws").to_string_lossy().into_owned(),
                persona: "Test".to_owned(),
                model: None,
                effort: ReasoningEffort::Default,
                auth_mode: AuthMode::Subscription,
                permissions: PermissionMode::Manual,
            })
            .unwrap();
        let ctx = McpSessionContext {
            bot_id: architect.id,
            session_id: main.id,
        };
        mgr.begin_kanban_plan("auth", main.id).unwrap();
        let args = json!({
            "board": "auth",
            "tasks": [
                { "key": "ui", "title": "Login UI", "depends_on": ["api"] },
                { "key": "api", "title": "OAuth API", "bot_name": "architect" }
            ]
        });
        let out = execute_tool(&mgr, &ctx, "kanban_create_batch", &args)
            .await
            .unwrap();
        assert!(out.contains("Created 2 Kanban tasks"), "{out}");
        assert!(out.contains("wait as a plan"), "{out}");
        let tasks = mgr.store.list_kanban_tasks(Some("auth")).unwrap();
        assert_eq!(tasks.len(), 2);
        assert!(tasks.iter().all(|t| t.status == KanbanStatus::Planned));
        let ui = tasks.iter().find(|t| t.title == "Login UI").unwrap();
        let api = tasks.iter().find(|t| t.title == "OAuth API").unwrap();
        assert_eq!(ui.parent_ids, vec![api.id]);
        assert_eq!(api.assignee_bot_id, Some(architect.id));

        // Unknown bots and cycles create nothing.
        let bad_bot = json!({ "board": "auth", "tasks": [{ "key": "x", "title": "X", "bot_name": "ghost" }] });
        assert!(
            execute_tool(&mgr, &ctx, "kanban_create_batch", &bad_bot)
                .await
                .is_err()
        );
        let cycle = json!({ "board": "auth", "tasks": [
            { "key": "a", "title": "A", "depends_on": ["b"] },
            { "key": "b", "title": "B", "depends_on": ["a"] }
        ] });
        assert!(
            execute_tool(&mgr, &ctx, "kanban_create_batch", &cycle)
                .await
                .is_err()
        );
        assert_eq!(mgr.store.list_kanban_tasks(Some("auth")).unwrap().len(), 2);

        // Tainted sessions can never plan work.
        assert!(!untrusted_tool_allowed("kanban_create_batch"));
        mgr.mark_session_untrusted(main.id).await;
        let err = execute_tool(&mgr, &ctx, "kanban_create_batch", &args)
            .await
            .unwrap_err();
        assert!(err.contains("Blocked"), "{err}");
    }

    #[tokio::test]
    async fn cross_bot_reads_are_operator_opt_in_and_never_for_tainted_sessions() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(tmp.path()).unwrap());
        let engine = Arc::new(ReplayEngineFactory::builtin_fixture());
        let mgr = SessionManager::new(Arc::clone(&store), engine, None, "test".to_owned());
        let mk = |name: &str| CreateBotSpec {
            acp: None,
            name: name.to_owned(),
            engine: EngineKind::ClaudeCode,
            workspace_path: tmp.path().join(name).to_string_lossy().into_owned(),
            persona: "Test".to_owned(),
            model: None,
            effort: ReasoningEffort::Default,
            auth_mode: AuthMode::Subscription,
            permissions: PermissionMode::Manual,
        };
        let (alpha, alpha_main) = mgr.create_bot(&mk("alpha")).unwrap();
        let (beta, beta_main) = mgr.create_bot(&mk("beta")).unwrap();
        for (bot, session, text) in [
            (&alpha, &alpha_main, "zebrafish alpha own note"),
            (&beta, &beta_main, "zebrafish beta private note"),
        ] {
            store
                .append_event(
                    session.id,
                    bot.id,
                    EventPayload::UserMessage {
                        steered: false,
                        delivery_id: Uuid::new_v4(),
                        text: text.to_owned(),
                        attachments: Vec::new(),
                    },
                )
                .unwrap();
        }

        let ctx = McpSessionContext {
            bot_id: alpha.id,
            session_id: alpha_main.id,
        };
        let args = json!({ "query": "zebrafish", "all_bots": true });
        let all = json!({ "all_bots": true });
        let beta_ctx = McpSessionContext {
            bot_id: beta.id,
            session_id: beta_main.id,
        };
        execute_tool(
            &mgr,
            &beta_ctx,
            "schedule_create",
            &json!({ "name": "beta-secret-job", "kind": "every", "spec": "3600", "prompt": "x" }),
        )
        .await
        .unwrap();

        // Default: all_bots is ignored, only alpha's own history is returned.
        assert!(!mgr.allow_cross_bot_history());
        let out = execute_tool(&mgr, &ctx, "history_search", &args)
            .await
            .unwrap();
        assert!(out.contains("alpha own note"), "{out}");
        assert!(!out.contains("beta private note"), "{out}");
        assert!(out.contains("cross-bot access is disabled"), "{out}");
        let jobs = execute_tool(&mgr, &ctx, "schedule_list", &all)
            .await
            .unwrap();
        assert!(!jobs.contains("beta-secret-job"), "{jobs}");
        assert!(jobs.contains("cross-bot access is disabled"), "{jobs}");
        let evo = execute_tool(&mgr, &ctx, "evolution_status", &all)
            .await
            .unwrap();
        assert!(evo.contains("cross-bot access is disabled"), "{evo}");

        // Operator opt-in: trusted sessions may search across bots.
        mgr.set_allow_cross_bot_history(true);
        let out = execute_tool(&mgr, &ctx, "history_search", &args)
            .await
            .unwrap();
        assert!(out.contains("beta private note"), "{out}");
        let jobs = execute_tool(&mgr, &ctx, "schedule_list", &all)
            .await
            .unwrap();
        assert!(jobs.contains("beta-secret-job"), "{jobs}");
        let evo = execute_tool(&mgr, &ctx, "evolution_status", &all)
            .await
            .unwrap();
        assert!(!evo.contains("cross-bot access is disabled"), "{evo}");

        // Tainted sessions stay restricted to their own bot even with the opt-in.
        mgr.mark_session_untrusted(alpha_main.id).await;
        let out = execute_tool(&mgr, &ctx, "history_search", &args)
            .await
            .unwrap();
        assert!(out.contains("alpha own note"), "{out}");
        assert!(!out.contains("beta private note"), "{out}");
        let jobs = execute_tool(&mgr, &ctx, "schedule_list", &all)
            .await
            .unwrap();
        assert!(!jobs.contains("beta-secret-job"), "{jobs}");
        let evo = execute_tool(&mgr, &ctx, "evolution_status", &all)
            .await
            .unwrap();
        assert!(evo.contains("cross-bot access is disabled"), "{evo}");
    }

    #[test]
    fn stale_session_mcp_configs_are_removed_except_live_ones() {
        let tmp = tempfile::tempdir().unwrap();
        let run = tmp.path().join("run");
        let write = |sid: Uuid| {
            write_session_mcp_config(&run, sid, Uuid::new_v4(), "http://127.0.0.1:1/mcp", "t")
                .unwrap()
        };
        let live = write(Uuid::new_v4());
        let stale_a = write(Uuid::new_v4());
        let stale_b = write(Uuid::new_v4());
        let sidecar = run.join(format!("native-session-{}.txt", Uuid::new_v4()));
        std::fs::write(&sidecar, "thread").unwrap();
        std::fs::create_dir(run.join("mcp-dir.json")).unwrap();

        let removed =
            remove_stale_session_mcp_configs(&run, &std::iter::once(live.clone()).collect());
        assert_eq!(removed, 2);
        assert!(live.is_file());
        assert!(!stale_a.exists() && !stale_b.exists());
        // Native session ids and anything that is not a session MCP config stay.
        assert!(sidecar.is_file());
        assert!(run.join("mcp-dir.json").is_dir());
        // A missing directory is not an error.
        assert_eq!(
            remove_stale_session_mcp_configs(&tmp.path().join("missing"), &Default::default()),
            0
        );
    }

    #[tokio::test]
    async fn daemon_startup_sweeps_stale_session_mcp_configs() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(tmp.path()).unwrap());
        let leftover = write_session_mcp_config(
            &store.runtime_dir(),
            Uuid::new_v4(),
            Uuid::new_v4(),
            "http://127.0.0.1:1/mcp",
            "old-token",
        )
        .unwrap();
        let mgr = SessionManager::new_awaiting_startup(
            Arc::clone(&store),
            Arc::new(ReplayEngineFactory::builtin_fixture()),
            None,
            "test-host".to_owned(),
        );
        assert!(leftover.is_file());
        mgr.complete_startup();
        assert!(!leftover.exists());
    }

    #[cfg(unix)]
    #[test]
    fn session_mcp_config_is_owner_only_from_creation() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let run = tmp.path().join("run");
        let session_id = Uuid::new_v4();
        let process_token = Uuid::new_v4();
        // A stale world-readable file must be replaced, not written into.
        std::fs::create_dir_all(&run).unwrap();
        let stale = run.join(format!("mcp-{session_id}-{process_token}.json"));
        std::fs::write(&stale, "{}").unwrap();
        std::fs::set_permissions(&stale, std::fs::Permissions::from_mode(0o644)).unwrap();

        let path = write_session_mcp_config(
            &run,
            session_id,
            process_token,
            "http://127.0.0.1:1/mcp",
            "hsp_secret",
        )
        .unwrap();
        assert_eq!(path, stale);
        let file_mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        let dir_mode = std::fs::metadata(&run).unwrap().permissions().mode() & 0o777;
        assert_eq!(file_mode, 0o600);
        assert_eq!(dir_mode, 0o700);
        assert!(
            std::fs::read_to_string(&path)
                .unwrap()
                .contains("Bearer hsp_secret")
        );
    }
}
