use super::*;

pub(super) fn tool_definitions() -> Value {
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

/// Core tools Antigravity loads eagerly (full schema in the prompt) for Antigravity bots;
/// every other Hespa tool stays lazy behind Antigravity's `call_mcp_tool`. Kept small:
/// each eager schema costs prompt tokens on every turn.
pub(super) const ANTIGRAVITY_EAGER_TOOLS: &[&str] = &[
    "memory_remember",
    "memory_recall",
    "bot_list",
    "bot_message",
    "thread_open",
    "schedule_create",
    "nothing_to_do",
];

/// `tools/list` for one session: Antigravity bots get
/// `_meta: {"antigravity/alwaysLoad": true}` on [`ANTIGRAVITY_EAGER_TOOLS`]; every other
/// engine gets [`tool_definitions`] unchanged.
pub(super) fn tool_definitions_for(antigravity: bool) -> Value {
    let mut tools = tool_definitions();
    if antigravity && let Value::Array(list) = &mut tools {
        for tool in list.iter_mut() {
            let eager = tool
                .get("name")
                .and_then(Value::as_str)
                .is_some_and(|n| ANTIGRAVITY_EAGER_TOOLS.contains(&n));
            if eager && let Some(obj) = tool.as_object_mut() {
                obj.insert("_meta".to_owned(), json!({"antigravity/alwaysLoad": true}));
            }
        }
    }
    tools
}

pub(super) fn core_tool_definitions() -> Value {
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
            "name": "channel_send",
            "description": "Send a message (and optionally one file from your workspace) to a connected chat channel right now, e.g. when the user asks \"send me that on Telegram\". Use it instead of a reminder for anything that should go out immediately. Returns where it was delivered.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "target": { "type": "string", "description": "telegram[:chat_id], discord[:channel_id], slack[:channel_id], matrix[:room_id], signal[:number] or email[:address]. Without an id it goes to that channel's Inbox chats (direct messages or chats routed with inbox = true); an explicit id must be in the bridge allowlist" },
                    "text": { "type": "string", "description": "Message text (Markdown is fine)" },
                    "file": { "type": "string", "description": "Optional path of a file inside your workspace to attach (document, image, data, archive, audio or video; no source files or secrets)" }
                },
                "required": ["target", "text"]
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

pub(super) fn workflow_tool_definitions() -> Value {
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

pub(super) fn v04_tool_definitions() -> Vec<Value> {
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
