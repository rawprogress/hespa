# Permissions

Engines ask before they run tools such as shell commands or file edits. Hespa routes
those requests to you in every client and lets you decide how much a bot may do on its
own.

## Permission modes

Each bot has a mode (`--permissions` on create/update, `/mode` or `Shift+Tab` in the TUI,
the mode pill in the Web composer):

| Mode | Label in the clients | What the bot may do without asking |
|---|---|---|
| `bypassPermissions` | Autonomous (bypass) · default | Runs shell commands, edits files and uses the network without asking you. The default, for autonomous work. |
| `acceptEdits` | Edit files | Edits files in its workspace without asking; asks before shell commands and other risky actions. |
| `plan` | Plan only | Only reads and plans; shows you a plan to approve before it changes anything. |
| `manual` | Ask first | Asks you before every shell command, file edit or other risky action. |
| `dontAsk` | Never ask, deny | Never asks you; anything that would need your approval is refused. |
| `auto` | Auto review | Claude Code's classifier-based auto mode; Codex uses its `auto_review` reviewer; other engines treat it like `manual`. |

The bot forms (onboarding, New Bot, Edit Bot, the endpoint form) show this sentence under
the selected mode in the TUI and the Web PWA; `hespa onboard` lists them before asking.

On the command line the modes are spelled `bypass`, `manual`, `accept-edits`, `plan`,
`dont-ask` and `auto` (`hespa bot update coder --permissions accept-edits`).

Mode changes apply to a warm engine process without restarting it. How the modes map to
Codex is listed under [Engines](engines.md#codex-permission-mapping).

## Prompts

Three kinds of prompts can wait for you:

- **Permission prompts**: allow once, always allow (when the engine suggests a rule such
  as `Bash(npm test:*)`), or reject with an optional reason.
- **Questions** (`AskUserQuestion`): pick options or answer in your own words.
- **Plan reviews** (`ExitPlanMode`): approve with auto-accepted edits, approve with manual
  review, or keep planning with feedback.

They appear at the same time in the TUI (prompt bar, `Tab` to focus), the Web PWA,
`hespa needs`, chat channels (buttons) and push notifications (Allow / Deny actions).
The first answer wins; the others are withdrawn. Prompts the engine resolves itself are
withdrawn as well.

```bash
hespa needs                                   # everything waiting, most urgent first
hespa needs allow perm:1a2b3c4d               # or: always | deny --reason "…"
hespa answer <session> --decision approve-auto
```

## Guard hooks

A `tool_pre` shell hook runs before every tool call, **including in `bypassPermissions`**,
and can deny it:

```bash
hespa hook add-shell guard --events tool_pre --cmd "./scripts/tool-guard.sh" --timeout 10
```

The hook receives the tool call as JSON on stdin. `exit 2` (stderr is the reason) or
`{"decision":"deny","reason":"…"}` on stdout denies the call; `{"decision":"allow"}`,
`{"decision":"ask"}` and `{"additional_context":"…"}` are supported too. A hook that fails
denies the call unless it was added with `--fail-open`. For Claude Code this uses the
official `PreToolUse` hook callback. See [Hooks and webhooks](../guides/hooks-and-webhooks.md).

## Untrusted input

Sessions that ingest content from outside (email, webhook payloads, GitHub issues and CI
logs, feed and calendar watches) are **tainted**. A tainted session runs with `manual`
instead of `bypassPermissions` or `acceptEdits`, so the engine asks before it runs
commands or edits files, and it may only use a read-only allowlist of Harness-MCP tools:
memory writes, scratchpad writes, scheduling and agent-written host commands are blocked.
Autopilot tasks born from untrusted input are never shipped or merged without your
approval.

To keep the bot's own mode for one source, set `trust_tools = true` under `[email]`,
`[webhooks]`, `[github]` or `[watch]`; the MCP allowlist still applies, except that such
sessions may also send to a chat with `channel_send`. The full model,
including which sources count as trusted, is on the [Security](../project/security.md#trust-model)
page.

## Isolation

For stronger isolation, run a bot inside a hardened container with
[`hespa bot sandbox`](../guides/container-sandbox.md). The sandbox fails closed: if the
container runtime is missing, the bot does not run on the host instead.
