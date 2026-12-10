# Harness-MCP tools

Every session receives an ephemeral MCP configuration (mode `0600`) that points at the
daemon's loopback `/mcp` endpoint, next to the bot's own MCP servers. These are the tools
it offers:

| Tool | Purpose |
|---|---|
| `thread_open` / `thread_done` | Open an isolated sub-thread (optionally in a Git worktree) and report a concise summary back to Main |
| `goal_status` / `goal_complete` | Inspect active goal progress or request completion (refused if any shell quality gate fails) |
| `kanban_list` / `kanban_show` / `kanban_create` / `kanban_comment` / `kanban_complete` / `kanban_block` / `kanban_request_review` | Coordinate multi-agent Kanban tasks, comments, cross-engine reviews, and completion |
| `kanban_create_batch` | Create a whole task DAG atomically (`key` + `depends_on`, cycles rejected); the tasks wait as an epic plan for approval unless the board auto-approves |
| `kanban_review_verdict` | Reviewer only: `approve` (ship or complete) or `changes` with `findings[]` (sent back to the coder's worktree session for a fix round and re-review) |
| `playbook_list` / `playbook_search` / `playbook_read` / `playbook_contribute` / `playbook_queue_add` | Query curated domain Playbooks and contribute craft lessons during coding turns |
| `bot_message` / `remote_bot_message` | Send an async message to another local bot or a bot on a remote Tailscale host (rate-limited) |
| `memory_remember` / `memory_recall` / `memory_invalidate` / `memory_history` | Record, recall, invalidate, and inspect bi-temporal ACT-R semantic facts (blocked during untrusted turns). Single-valued predicates supersede the previous object; multi-valued ones (`likes`, `knows`, `uses`, `member_of`, …, or an explicit `cardinality: "many"`) accumulate |
| `history_search` / `knowledge_search` | Query the bot's own persisted session history (SQLite FTS5; cross-bot only with `allow_cross_bot_history = true`) or shared `shared/KNOWLEDGE/` Markdown notes |
| `schedule_create` / `schedule_list` / `schedule_delete` | Manage cron, interval, one-shot, heartbeat, webhook, and `file_watch` jobs |
| `job_scratch_read` / `job_scratch_write` | Read or update a recurring job's persistent 64 KiB private scratchpad (write blocked on untrusted turns) |
| `skill_propose` | Propose a reusable `SKILL.md` into the Library; auto-activated by default (`auto_confirm_evolution`), otherwise held `archived` for operator approval in the Inbox |
| `user_core_propose` | Propose an addition to `shared/USER.md`; appended right away by default (`auto_confirm_memory`), otherwise held in the Inbox for operator approval |
| `channel_send` | Send text and optionally one workspace file to a chat channel now (`telegram[:chat]`, `discord[:channel]`, `slack[:channel]`, `matrix[:room]`, `signal[:number]`, `email[:address]`); an explicit chat must be allowlisted, no chat = the bridge's Inbox chats. Returns where it was delivered. Blocked on untrusted turns unless the source has `trust_tools = true` |
| `nothing_to_do` | Signal that a heartbeat or periodic check needs no user attention (terminal tool) |
| `bot_list` / `bot_create` | Inspect existing bots or provision a new bot workspace conversationally |

The server is reachable only on loopback, and every session has its own random Bearer
token that is revoked when the session ends. Tools that write memory, scratchpads or
host commands are blocked during [untrusted turns](../concepts/permissions.md#untrusted-input).
The engine decides on its own when to call these tools; Hespa never injects tool calls.

Playbook tools and the experimental Evolution tools (`evolution_status`,
`evolution_propose`, `evolution_archive_list`) may change between releases.
