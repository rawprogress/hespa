# Memory

Hespa keeps four kinds of long-term information, all owned by the daemon:

| Kind | Where | Used for |
|---|---|---|
| **Facts** | `memory.db` | Small statements about people, projects and decisions, with time and provenance |
| **User profile** | `shared/USER.md` | Who you are and how you like to work, shared by all bots |
| **Knowledge notes** | `shared/KNOWLEDGE/*.md` | Longer Markdown notes any bot can search |
| **History** | `hespa.db` (FTS5) | Every message of every session, full-text searchable |

The engines' own memory (`CLAUDE.md`, Claude Code auto-memory, …) is untouched and keeps
working next to it.

## Facts

A fact is a `(subject, predicate, object)` triple, for example
`deploy | target | eu-central-1`, or a plain note. Facts are **bi-temporal**: each one
records when it became true (`valid_from`), when it stopped being true (`valid_until`), and
when Hespa learned it (`observed_at`). Replacing a fact closes the old one instead of
deleting it, so `history` shows how something changed.

Recall uses an ACT-R activation model: facts that are used often and recently rank
higher, and related entities are pulled in one hop away. Recall is explicit; nothing is
injected into a prompt automatically.

```bash
hespa memory remember "deploy" "target" "eu-central-1"
hespa memory remember "Always run cargo clippy before committing"
hespa memory recall "deploy"
hespa memory history "deploy"
hespa memory invalidate <fact-id> --reason "migrated to us-east-1"
```

TUI and Web: `/remember <note>` or `/remember subject | predicate | object`, and the
Memory view. Saved facts show a short confirmation toast.

Agents use the MCP tools `memory_remember`, `memory_recall`, `memory_invalidate` and
`memory_history`. Single-valued predicates replace the previous object; multi-valued
ones (`likes`, `knows`, `uses`, `member_of`, …, or an explicit `cardinality: "many"`)
accumulate. Facts can be global or scoped to one bot.

**Trust:** memory writes are blocked during [untrusted turns](permissions.md#untrusted-input).
Trusted writes apply directly by default (`auto_confirm_memory = true`); set it to `false`
to review them in the Inbox first.

## User profile

Agents propose additions to `shared/USER.md` with `user_core_propose`. Like facts, they are
applied directly by default or held for approval in the Inbox
(`hespa inbox approve <id>`).

## Knowledge notes

Markdown files in `shared/KNOWLEDGE/` are searchable by every bot through
`knowledge_search` and listed with `hespa knowledge list` and the Knowledge view.

## History

`hespa search`, TUI `Ctrl+F` and Web search query all sessions. Agents query their own
bot's history with `history_search`; cross-bot search needs
`allow_cross_bot_history = true` and never includes sessions that ingested untrusted
content.

## Playbooks

For curated domain knowledge built from videos, articles, PDFs and code, see
[Playbooks](../guides/playbooks.md) (experimental).
