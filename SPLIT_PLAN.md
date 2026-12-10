## Q5 — split large files (plan only, no code yet)

Base: main 1b619d4. Every step is a **pure move**: code is cut and pasted unchanged into child modules, with `pub use` / `mod` lines so paths stay the same. No renames, no signature changes, no behaviour changes. Rust allows several `impl SessionManager` / `impl AppState` blocks in child modules (`manager/cockpit.rs` already does this), so methods can move without call-site edits. Each step is a separate small PR: reviewers can check `git diff -M` similarity, and in-flight branches only have to rebase against one area at a time.

### The 15 largest files and the open PRs that touch them

| # | File | Lines | Touched by open PRs |
|---|------|------:|---------------------|
| 1 | hespa-channels/src/discord.rs | 7643 (tests 2525) | #66 |
| 2 | hespa-daemon/src/manager.rs | 7462 (inline tests 2070) | #61 #66 #67 #68 |
| 3 | hespa-channels/src/telegram.rs | 7244 (tests 2680) | #66 |
| 4 | hespa-tui/src/input/tests.rs | 6627 | #61 #67 |
| 5 | hespa-channels/src/slack.rs | 5378 (tests 1170) | #66 (#60 merged) |
| 6 | hespa-daemon/src/mcp.rs | 5075 (tests 2496) | #61 #67 #68 |
| 7 | hespa-web/frontend/src/lib/store.tsx | 4635 | #61 #62 #65 #66 #67 #68 |
| 8 | hespa-daemon/src/server.rs | 4149 (tests 1204) | #61 #66 #67 #68 |
| 9 | hespa-proto/src/lib.rs | 3566 | #61 #62 #66 #67 #68 |
| 10 | hespa-cli/src/commands.rs | 3500 | #64 #67 #68 |
| 11 | hespa-tui/src/ui/tests.rs | 3391 | #61 #66 #68 |
| 12 | hespa-cli/src/main.rs | 3378 (tests 2318) | #61 #64 #65 #66 #67 |
| 13 | hespa-tui/src/app/mod.rs | 3046 | #61 #66 #67 #68 |
| 14 | hespa-daemon/src/manager_v5.rs | 2946 | #61 #66 |
| 15 | hespa-tui/src/ui/modals_v03.rs | 2927 | #67 #68 |

Next in size, not in scope: tui input/modals_v03.rs 2760, channels common.rs 2728, tui input/actions.rs 2559, cli commands_v04.rs 2525, daemon db/tests.rs 2510.

### Proposed splits

**Channel bridges** (discord.rs, telegram.rs, slack.rs → `discord/`, `telegram/`, `slack/` directories). The files already have section banners; the cuts follow them:
- `mod.rs`: public bridge type, builder and run loop (`DiscordBridge`, …)
- `helpers.rs`: pure auth, routing, chunking and command parsing (`DiscordCommand`, `PermAction` / `PermCallback`)
- `wire.rs`: gateway / Bot API / Socket Mode wire types and envelope parsing
- `api.rs`: REST client with rate-limit handling
- `state.rs`: bridge state core (routing, sessions, authorization, debounce, delivery)
- `frames.rs`: `handle_server_frame` / `handle_session_event` (daemon → channel)
- `prompts.rs`: permission, question and plan cards (forward, update, resolve, answer)
- `inbound.rs`: inbound messages, attachments, interactions, `dispatch_to_bot`
- `commands.rs`: slash commands (`/needs`, `/bots`, `/status`, …)
- `tasks.rs`: background supervisors (daemon WS, gateway / poller / socket, sender)
- `tests.rs`

Result: about 10 files of at most ~1000 lines per bridge.

**`manager.rs` + `manager_v5.rs`** (one `impl SessionManager` each, about 5000 and 2900 lines) → `manager/*.rs`, each holding its own `impl SessionManager` block:
- `startup.rs`: new, build, complete_startup
- `settings.rs`: the setters and getters for config, quota, notifications, update status
- `bots_sessions.rs`: bot, thread, fork and session CRUD, replay, search
- `jobs.rs`: jobs, job runs, digests, pre-checks, `execute_job_action`
- `inbox.rs`: postfach and proposals
- `library.rs`: library and catalog (plus curation from v5)
- `memory.rs`: memory and knowledge
- `rooms.rs`
- `remote.rs`: hosts and remote streams
- `turns.rs`: send, steer, interrupt, permissions, questions, attendance
- `pump.rs`: `pump_inbox*` and the harness note
- `processes.rs`: warm processes, MCP release, eviction, idle reaping, shutdown
- `engine_events.rs`: `handle_engine_event`, about 540 lines
- From v5:
  - `goals_loops.rs`
  - `kanban.rs` (incl. review / PR / epic)
  - `hooks.rs` (tool hooks, `on_turn_complete_v5`)
  - `playbooks.rs`
  - `pairing_sandbox.rs`

The inline `mod tests` moves to `manager/tests.rs`. After the split, `manager.rs` keeps the types (`SessionManager`, `ManagerError`, `ActiveJobRun`, …) at about 450 lines, and `manager_v5.rs` disappears.

**`mcp.rs`** → `mcp/`:
- `mod.rs`: registry and HTTP handler
- `definitions.rs`: the four `*_tool_definitions` functions, about 560 lines of JSON
- `guards.rs`: untrusted / cross-bot / sandbox / kanban checks and arg parsing
- `config_files.rs`: writing and removing session MCP configs
- `tests.rs`

`execute_tool` (about 1570 lines, one `match`) stays as is in this step. Splitting it per domain (`tools/memory.rs`, `tools/kanban.rs`, …) means extracting match arms into functions, which is **not** a pure move. I'd do that as an optional phase B with its own green light.

**`server.rs`** → `server/`:
- `mod.rs`: router and serve
- `http_security.rs`: origin, auth and bearer helpers, about 200 lines
- `handlers.rs`: health, deliverable, webhook
- `socket.rs`: `handle_socket`, gate, resend / resync, broadcast forwarder
- `dispatch.rs`: `dispatch_frame` unchanged, about 1550 lines; splitting it per domain is phase B, same reasoning as above
- `tests.rs`

**`proto/lib.rs`** → modules with `pub use` at the crate root, so no import changes anywhere:
- `config.rs`: lines 1–720 (config types)
- `bots.rs`: engine kinds, auth, permissions, `Bot`
- `sessions.rs`: `Session`, `EventPayload`, task lists, usage
- `memory.rs`: memory, rooms, worktrees, checkpoints, audit
- `jobs.rs`: jobs, postfach, proposals
- `library.rs`: knowledge, library, hosts, quota
- `frames.rs`: `ClientFrame` / `ServerFrame`, about 1200 lines

**CLI**:
- `main.rs`: the `Commands` enum goes to `cli_args.rs` and the tests (2318 lines) to `main_tests.rs`. `main()` dispatch stays.
- `commands.rs` → `commands/{bot, session, job, inbox, knowledge, memory, room, audit_quota, library, host}.rs`, each holding its Action enum and its `run_*`.

**TUI**:
- `app/mod.rs`: `AppState` methods go to `app/{job_forms.rs, bot_forms.rs, popups.rs (slash / context-ref / switcher), sidebar_rows.rs, composer_edit.rs}`. The struct and `new` stay.
- `ui/modals_v03.rs`: one file per modal: jobs (`draw_v03_modal`, about 1270 lines), memory, rooms, library, hosts, knowledge, quota.
- `input/tests.rs` (6627) and `ui/tests.rs` (3391): split by area (chat, composer, kanban, jobs, modals, …) with a shared `test_support.rs`.

**Web `store.tsx`** → `lib/store/`:
- `context.tsx`: provider, state and actions
- `frames.ts`: the `handleFrame` reducer switch
- `slash.ts`: slash commands
- `constants.ts`: `HESPA_SLASH_COMMANDS`, themes
- `index.ts`: re-exports, so `@/lib/store` imports stay unchanged

### Order (after the queue #61 → #62 → #65 → #66 → #67 → #68 → #64 has drained)

1. **Test-only moves** (lowest risk, about 15k lines). Tests out of manager, mcp, server, the channel bridges and cli main; split `input/tests.rs` and `ui/tests.rs`. New feature PRs that add tests only need to add them to the new file.
2. **Channel bridges.** Only #66 touches them; once it has merged, no other work is open there.
3. **proto `lib.rs`.** Must come after #62 (ts-rs derives on every type).
4. **CLI** (`commands.rs`, `main.rs` args). After #64 (docs generate the CLI reference from clap; it should be unaffected, but it touches both files).
5. **TUI** (`app/mod.rs`, `modals_v03.rs`).
6. **Daemon** `manager` / `manager_v5` → `manager/*`, then `mcp`, then `server`. These are the most contended files, so they go when nothing else is in flight. One PR each, merged immediately, to keep the conflict window short.
7. **Web `store.tsx`.** After #62 (typed frames) and #65 (store reducer tests), which reshape the same code.
8. *(Optional, separate green light)* Phase B: per-domain extraction of `execute_tool` and `dispatch_frame`.

For each step:
- `make check`
- `git diff -M --stat` shows only renames or near-100% similarity
- `cargo doc` and the public paths stay unchanged
- Web assets rebuilt only for step 7
- Each step lands within hours, and others rebase onto it right away.
