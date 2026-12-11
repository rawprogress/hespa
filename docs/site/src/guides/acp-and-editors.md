# ACP agents and editor integration

The [Agent Client Protocol](https://agentclientprotocol.com) (ACP) connects editors and coding agents over JSON-RPC on stdio. Hespa uses it in both directions:

- **ACP agents as engines**: any ACP agent (Gemini CLI, Antigravity CLI, opencode, Goose, or your own) can run a Hespa bot.
- **Hespa as an ACP agent**: `hespa acp` lets Zed, JetBrains IDEs or Neovim talk to your Hespa bots.

## Run a bot on an ACP agent

1. **Install the agent and log in once** by running it interactively (for example `gemini`, `agy`, or `opencode auth login`). Hespa never handles the agent's login.

2. **See which presets are detected:**

   ```bash
   hespa doctor          # lists the ACP presets found on PATH
   ```

   | Preset | Command | Detected via |
   |---|---|---|
   | `gemini` | `gemini --acp` (`--experimental-acp` on older releases) | `gemini_bin` / `PATH` |
   | `agy` | `agy acp` | `agy_bin` / `PATH` |
   | `opencode` | `opencode acp` | `PATH` |
   | `goose` | `goose acp` | `PATH` |

3. **Create the bot:**

   ```bash
   hespa bot create pair --acp-preset opencode --permissions manual
   hespa bot create custom --acp-command "my-agent --acp" --acp-env MY_AGENT_LOG=warn
   hespa bot update pair --acp-preset goose     # switch the agent later
   ```

   In the TUI and the Web PWA, choose the ACP engine in the bot editor; detected presets are listed there.

   To run OpenCode against any OpenAI-compatible model server (Venice, OpenRouter, Ollama, LM Studio…) with a model picked from the endpoint's list, use an [endpoint bot](openai-compatible-endpoints.md) instead. With `--api-key-env`, the key is passed in the agent's own variable (`GEMINI_API_KEY` for `gemini` and `agy`).

### What you get

- One warm agent process per session. Text, thoughts, tool calls with diffs, plans, slash commands, modes and usage are shown like any other engine's output.
- Permission requests use the normal Hespa flow (allow once, always, reject). `bypassPermissions` answers them automatically, `manual` asks. A tool card appears once the agent has sent the tool's input, so edit cards show their diff.
- Hespa's MCP server and the bot's library MCP servers are passed to the agent per session.
- Sessions resume after a restart when the agent supports it. `/model` and `/mode` switch live. `plan` selects the agent's plan mode, whether the agent lists its modes as `modes` or (like OpenCode) as a `mode` configuration option; every other Hespa mode selects the agent's normal mode, so leaving plan mode never keeps the agent in it.
- Forking a whole thread continues a copy of the agent's conversation (`session/fork`) when the agent supports it (OpenCode, Antigravity). Other agents start the fork as a new conversation and say so.

### OpenCode specifics

- **Permission prompts.** OpenCode allows edits and shell commands without asking by default. Hespa starts it with `edit`, `bash` and `webfetch` set to `ask` (through `OPENCODE_CONFIG_CONTENT`, merged over your own OpenCode configuration and any value you set yourself), so the bot's permission mode decides: `manual` shows a card, `bypassPermissions` allows, `dontAsk` denies.
- **Hespa tools by name.** Hespa's MCP server is added with OpenCode's Code Mode turned off, so the model calls Hespa tools directly and they appear as `mcp__hespa__<tool>` instead of behind OpenCode's `execute` tool. Its token is passed in the environment, never written into the configuration. A conversation started before this change may be told once by OpenCode that the old `hespa` Code Mode namespace is gone; `/clear` starts a clean one.
- File reads and writes requested by the agent are limited to the workspace. Hespa does not offer the ACP terminal capability, so the agent's own shell tools (and the [container sandbox](container-sandbox.md), if enabled) apply.

Gemini and Antigravity bots created with `--engine gemini` / `--engine antigravity` also use ACP automatically when the installed CLI supports it (`[engine] native_acp = true`, the default). Set `native_acp = false` to keep the older headless `stream-json` adapters.

### Antigravity specifics

Bots on the Antigravity CLI (`--engine antigravity`, or the `agy` ACP preset) get a few adjustments that apply to no other engine:

- **Harness note in the system prompt.** `agy acp` announces a system-prompt append (`agentCapabilities._meta.antigravity.systemPrompt.append`). Hespa sends the harness note there when a session is created, instead of prepending a `<hespa_context>` block to the first message. Antigravity adds it after its own prompt, never replaces it, and keeps it through `/compact` and resumed sessions. Agents without the capability keep the `<hespa_context>` block.
- **MCP tool names.** Antigravity loads MCP tools lazily and calls them through its `call_mcp_tool` tool (`mcp_<server>_<tool>` when a tool is loaded eagerly). Hespa reports these calls as `mcp__<server>__<tool>`, the names Claude Code and Codex use, so permission rules, tool statistics and the evolution miner see the real tool.
- **Core tools load eagerly.** For Antigravity bots, `tools/list` marks a small set of core Hespa tools (`memory_remember`, `memory_recall`, `bot_list`, `bot_message`, `thread_open`, `schedule_create`, `nothing_to_do`) with `_meta: {"antigravity/alwaysLoad": true}`, so their full schemas are always in the prompt. All other tools stay lazy.
- **`ask_question`.** Antigravity ends the turn with the question as text and takes your next message as the answer. Hespa records the open question as answered by your next message, not as a failed tool.
- **Timers.** The harness note tells the agent to use `schedule_create` for reminders and recurring work. Antigravity's native timers only live as long as the agent process, which Hespa stops after 10 idle minutes.

### Isolated Antigravity profile

By default an Antigravity bot uses your own Antigravity profile (`~/.gemini`), so every global skill, custom command and MCP server you set up for `agy` also loads into the bot. To give a bot a clean profile of its own, opt in per bot:

- **CLI**: `hespa bot update <bot> --isolated-profile on` (`off` = always shared, `default` = follow the config key).
- **TUI**: Edit Bot (`/edit` or the command menu), field **Profile**.
- **Web PWA**: Edit Bot, **Antigravity Profile**.
- **Default for all bots** without their own setting: `[engine.antigravity] isolated_profile = true` in `config.toml` (off by default).

Hespa then starts `agy acp --gemini-dir <data_dir>/engines/antigravity/<bot_id>`. Your sign-in is shared, so no new login is needed. Skills from the bot's Hespa library still reach it through its workspace. The isolated profile needs the ACP route (`[engine] native_acp = true`, the default). `agy --print` has no profile option, so with `native_acp = false` the bot keeps the shared profile and the daemon logs a warning.

Antigravity keeps its conversations inside the profile. When you switch an existing thread to the other profile, its earlier Antigravity conversation cannot be resumed there. The thread shows a one-time notice and the agent starts a new conversation. Hespa's own history of the thread is unchanged.

## Use Hespa bots from your editor

`hespa acp` is an ACP server on stdio. Each new editor session opens a new thread ("ACP Editor Session") on the chosen bot, so the conversation is also visible in the TUI, the Web PWA and `hespa session list`.

1. **Make sure the daemon runs** (`hespa daemon start` or the OS service) and the bot exists.

2. **Register Hespa as an agent server in the editor.** For Zed, in `settings.json`:

   ```json
   {
     "agent_servers": {
       "Hespa": {
         "command": "hespa",
         "args": ["acp", "--bot", "coder"]
       }
     }
   }
   ```

   Other ACP clients (JetBrains AI Assistant, Neovim plugins such as CodeCompanion) take the same command and arguments in their own agent configuration. Without `--bot`, the first bot is used.

3. **Start a thread from the editor.** Replies, thoughts and tool calls stream into the editor; permission requests appear as the editor's own approval prompt.

The bot works in its own Hespa workspace, not in the folder open in the editor. To work on a project, create the bot with that project as its workspace: `hespa bot create coder --workspace ~/code/my-project`.

## Troubleshooting

- **"no bots configured on Hespa daemon"**: create a bot first (`hespa bot create`).
- **`bot … not found`**: the `--bot` value must match a bot name or id (`hespa bot list`).
- **An ACP agent is not listed**: it is not on the daemon's `PATH`. Use `--acp-command` with the full path.

## See also

- [Engines](../concepts/engines.md)
- [`hespa acp`](../reference/cli.md#hespa-acp), [`hespa bot create`](../reference/cli.md#hespa-bot-create)
- [OpenAI-compatible API](openai-api.md)
