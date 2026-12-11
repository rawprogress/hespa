# Memory

Hespa keeps four kinds of long-term information, all owned by the daemon:

| Kind | Where | Used for |
|---|---|---|
| **Facts** | `memory.db` | Small statements about people, projects and decisions, with time and provenance |
| **User profile** | `shared/USER.md` | Who you are and how you like to work, shared by all bots |
| **Knowledge notes** | `shared/KNOWLEDGE/*.md`, optional read-only vault | Longer Markdown notes any bot can search |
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
higher, and related entities are pulled in one hop away. Recall is explicit, with one
exception: when a bot's engine process starts, its Hespa note carries a short
`[Active Memory]` snapshot of the bot's most active facts (at most 12, about 1.5 KB).

Recall is indexed and language-aware: every word is stored Unicode-folded together with
its English and German stems, so "Deployments" finds "deploy", "Häuser" finds "Haus" and
"Straße" matches "strasse". A trigram index adds substring matches. Subjects and
predicates are deduplicated case- and diacritic-insensitively.

```bash
hespa memory remember "deploy" "target" "eu-central-1"
hespa memory remember "Always run cargo clippy before committing"
hespa memory remember --bot coder "deploy" "branch" "release"
hespa memory recall "deploy"
hespa memory history "deploy"
hespa memory invalidate <fact-id> --reason "migrated to us-east-1"
```

TUI and Web: `/remember <note>` or `/remember subject | predicate | object`, and the
Memory view. Saved facts show a short confirmation toast.

**Scope.** A fact is either shared across all bots or belongs to one bot. The rule is the
same in every client:

- `/remember` in a conversation stores the fact for the bot you are talking to (shared
  when no bot is selected).
- The Memory view's form (Web: *Scope*; TUI: `a`, then the *Scope* field with ←/→) and
  `hespa memory remember` store shared facts unless you pick a bot (`--bot <name|id>` in
  the CLI).

Facts a bot saved during a conversation remember where they came from (the thread and
message). The Web Memory view shows a "from <thread> · #<seq>" link on every such fact
that opens the thread at that message; in the TUI the selected fact shows its source and
`o` jumps there; `hespa memory list` prints it as `source <session>#<seq>`. Facts you add
by hand in the TUI or Web remember the thread that was open (without a message); facts
added with `hespa memory remember` have no source.

### Export, review and deleting for good

```bash
hespa memory export --format markdown -o memory.md   # or --format json (full, with history), --all, --bot <name>
hespa memory review                                   # facts that deserve a look
hespa memory forget <fact-id>                         # invalidate, keep the history
hespa memory forget <fact-id> --hard                  # delete with every version (asks; --yes for scripts)
hespa memory compact                                  # compact the access log now
```

- **Export** writes Markdown grouped by subject or a JSON document (`hespa.memory.export`
  v1) with every field and the full history. TUI: `e` / `E` in the Memory view or
  `/memory export [md|json]`; Web: Memory → Export.
- **Review** lists contradicting facts (a single-valued predicate with different values
  across scopes, or opposites such as `likes` / `dislikes`), inferred facts that were never
  confirmed or recalled, and facts not recalled for `[memory] stale_after_days` (default
  60). Keep, mark outdated or delete each one: TUI `R` or `/memory review`, Web Memory →
  Review. The `memory_review` routine action (`hespa job create … --action memory-review`,
  or the "Weekly memory review" recipe) posts the checklist to the Inbox and Needs-You.
- **Hard forget** deletes the fact with every earlier and later version, its access log
  and embeddings, scrubs audit entries that mention it and rewrites the WAL. TUI `D`
  (confirm with `y`), Web "Delete permanently". Copies outside `memory.db` (backups,
  earlier exports, transcripts) are not touched.
- The access log is compacted daily: the 16 newest accesses per fact are kept and older
  ones are folded into a counter, so ranking stays the same while the table stays small.

### Optional embeddings

For semantic recall, point Hespa at any OpenAI-compatible `/v1/embeddings` endpoint
(Ollama, LM Studio, vLLM, llama.cpp, oMLX or a cloud API). It is off by default.

```toml
[memory.embeddings]
enabled = true
base_url = "http://127.0.0.1:11434/v1"
model = "nomic-embed-text"
# api_key_env = "EMBEDDINGS_API_KEY"   # or "secret:<ref>"; local endpoints usually need none
```

The daemon embeds facts in the background and blends cosine similarity with lexical
relevance at recall time. When the endpoint is slow or down, recall stays lexical. The
Memory views and `hespa memory list` show embedding progress and the last error.

Agents use the MCP tools `memory_remember`, `memory_recall`, `memory_invalidate` and
`memory_history`. Single-valued predicates replace the previous object; multi-valued
ones (`likes`, `knows`, `uses`, `member_of`, …, or an explicit `cardinality: "many"`)
accumulate. Facts can be global or scoped to one bot.

**Trust:** memory writes are blocked during [untrusted turns](permissions.md#untrusted-input).
Trusted writes are stored as confirmed by default (`auto_confirm_memory = true`). With it
set to `false`, facts a bot saves are stored as *inferred* (they rank lower and show up in
the memory review until you confirm them), and `USER.md` additions wait in the Inbox for
your approval.

## User profile

`shared/USER.md` is copied into every bot's persona file (`CLAUDE.md`, `AGENTS.md` or
`GEMINI.md`) as a managed block, so every engine reads it the same way:

```text
<!-- hespa:user-core -->
...contents of shared/USER.md...
<!-- /hespa:user-core -->
```

**Workspaces inside a git repository** never get the profile text in the persona file,
because that file can be committed. The profile goes to `.hespa/user-core.md` in the
workspace. Hespa excludes that path in the repository's local `.git/info/exclude` (pattern
`**/.hespa/user-core.md`; `.gitignore` is not touched). The block then only references the
file, using each engine's own import syntax:

```text
CLAUDE.md, GEMINI.md:  @.hespa/user-core.md
AGENTS.md:             @[USER.md](.hespa/user-core.md)   (Antigravity)
```

Codex and other ACP agents cannot import files, so they get the profile in the harness note
at session start.

Hespa refreshes the block when an engine starts, after an approved addition and at daemon
start; edit `USER.md` itself, not the block. The block is capped at the `USER.md` budget
(4 KB). Persona files from older versions had an `@<data_dir>/shared/USER.md` import line
instead; it is replaced by the block. Files without the block or that line are never
touched.

Agents propose additions to `shared/USER.md` with `user_core_propose`. Like facts, they are
applied directly by default or held for approval in the Inbox
(`hespa inbox approve <id>`).

## Knowledge notes

Markdown files in `shared/KNOWLEDGE/` are searchable by every bot through
`knowledge_search` and listed with `hespa knowledge list` and the Knowledge view.

```bash
hespa knowledge save runbook ./runbook.md              # creates `runbook`
hespa knowledge save runbook ./runbook.md --overwrite  # replaces it
hespa knowledge delete runbook
```

Saving never replaces another doc silently: the CLI needs `--overwrite`, the TUI asks you
to save a second time, and the Web PWA asks for confirmation. Saving the doc you opened
replaces it directly. Delete a doc with `d` (twice) in the TUI knowledge view or the
trash button in the Web editor; vault notes are never deleted. The Web PWA confirms a save
or delete only after the daemon reports it done.

### Knowledge vault

Point Hespa at an existing folder of Markdown notes, for example an Obsidian vault:

```toml
[knowledge]
vault_path = "~/Notes"
# vault_untrusted_access = false   # tainted sessions only see shared/KNOWLEDGE/
```

The vault is searched recursively next to `shared/KNOWLEDGE/` and is **never written**
(hidden entries and symlinks are skipped, reads must stay inside the folder). Notes are
addressed as `vault:<relative path>`: bots use `knowledge_search`, `knowledge_list` and
`knowledge_read`; you use `hespa knowledge show <name>` or the TUI and Web knowledge views,
where vault notes are marked read-only. Sessions that hold untrusted content do not see
vault notes unless `vault_untrusted_access = true`.

## History

`hespa search`, TUI `Ctrl+F` and Web search query all sessions. Agents query their own
bot's history with `history_search`; cross-bot search needs
`allow_cross_bot_history = true` and never includes sessions that ingested untrusted
content.

## Playbooks

For curated domain knowledge built from videos, articles, PDFs and code, see
[Playbooks](../guides/playbooks.md) (experimental).
