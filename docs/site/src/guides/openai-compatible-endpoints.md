# OpenAI-compatible endpoints: Venice, Ollama, LM Studio…

A bot can run on any model server that speaks the OpenAI chat completions API: cloud providers such as Venice AI or OpenRouter, and local servers such as Ollama, LM Studio, vLLM or the llama.cpp server. You give Hespa a base URL, an optional API key and a model; Hespa lists the endpoint's models for you to pick from.

Hespa does not call the model itself. The agent loop runs in [OpenCode](https://opencode.ai), a coding agent that Hespa starts over [ACP](acp-and-editors.md) with a generated configuration pointing at your endpoint. Endpoint bots therefore get OpenCode's own tools (file edits, shell, search) plus the Hespa MCP tools (memory, threads, schedules, other bots), like any other bot.

This page is about bots that *use* an endpoint. To let other programs call your Hespa bots through an OpenAI-style API, see [OpenAI-compatible API](openai-api.md).

## Requirements

- **OpenCode on `PATH`**, for example `brew install opencode` or `npm i -g opencode-ai`. `hespa doctor` shows whether it was found. You do not need to log in to OpenCode or configure a provider there.
- **A model with tool calling.** Agent turns need tool calls. The model picker marks models the endpoint reports without tool calling; they can still be selected, but most turns will fail or do nothing useful.

## Create a bot

### CLI

```bash
# Cloud endpoint: the key is read from stdin (hidden prompt on a terminal), never from argv
hespa bot create venice --engine openai-compatible \
  --base-url https://api.venice.ai/api/v1 --api-key-stdin --model <model id>

# Or name a variable the daemon can read (its environment or <data_dir>/secrets.env)
hespa bot create router --engine openai-compatible \
  --base-url https://openrouter.ai/api/v1 --api-key-env OPENROUTER_API_KEY --model <model id>

# Local servers need no key
hespa bot create local --engine openai-compatible --base-url http://localhost:11434/v1 --model qwen3-coder:30b
```

List an endpoint's models before or after creating a bot:

```bash
hespa models list --base-url https://api.venice.ai/api/v1 --api-key-stdin
hespa models list --bot venice --search coder        # uses the bot's endpoint and stored key
hespa --json models list --base-url http://localhost:1234/v1 --refresh
```

The table marks models without tool calling with `!`. Change a bot later with `hespa bot update`:

```bash
hespa bot update venice --model <model id>            # switch models
hespa bot update venice --api-key-stdin               # replace the stored key
hespa bot update local --base-url http://gpu-box:8000/v1
hespa bot update venice --clear-api-key               # keyless from now on
hespa bot update coder --engine openai-compatible --base-url http://localhost:11434/v1   # convert a bot
```

### TUI

`/endpoint` (or `/new endpoint`, "New Endpoint Bot" in the command menu, `Ctrl+E` in the New Bot dialog) opens the endpoint form: name, workspace, base URL, API key (shown as dots) and model. `Enter` on the model field opens a searchable list of the endpoint's models with context size and capability hints; `Ctrl+R` fetches a fresh list. Edit Bot (`/edit`) and the model switch (`/model` without an argument, "Switch Model" in the command menu) show the same list for endpoint bots. Demo mode (`hespa tui --demo`) includes an endpoint bot and fake models.

### Web PWA

In **New Bot**, choose the engine **OpenAI-compatible endpoint**, enter the base URL and key, then **Load models** and pick one from the searchable list. **Edit Bot** can replace or remove the key and change the endpoint. The composer's model selector lists the endpoint's models for endpoint bots.

## Endpoint examples

| Server | Base URL | Key |
|---|---|---|
| Venice AI | `https://api.venice.ai/api/v1` | required |
| OpenRouter | `https://openrouter.ai/api/v1` | required |
| Ollama | `http://localhost:11434/v1` | none |
| LM Studio | `http://localhost:1234/v1` | none |
| vLLM | `http://<host>:8000/v1` | optional (`--api-key` of the server) |
| llama.cpp server | `http://<host>:8080/v1` | optional |

Paste the base URL as the provider documents it. A trailing `/`, `/models` or `/chat/completions` is removed.

## Models and capability hints

Hespa fetches `GET {base_url}/models` through the daemon with your key and lists every model, sorted by id. Where the endpoint reports them, the list shows the context window, tool calling, vision and reasoning support: Venice `model_spec`, OpenRouter `supported_parameters`, and the `capabilities` fields of Ollama and LM Studio. Models the endpoint reports as offline are labelled. Lists are cached for five minutes per endpoint and key; the refresh button, `Ctrl+R` or `--refresh` fetch a new one.

## Keys and isolation

- A key entered in a client goes to the daemon once (`set_bot_api_key`), which stores it in `<data_dir>/secrets.env` (mode `0600`) under `HESPA_BOT_KEY_<bot id>`. The bot record only holds that variable name. Clients show `stored (••••••••)` afterwards; the key is never sent back.
- When the bot runs, the key is put into OpenCode's environment as `HESPA_ENDPOINT_API_KEY`. It is not passed on the command line and not written to the generated configuration, which references `{env:HESPA_ENDPOINT_API_KEY}` instead.
- Hespa writes each endpoint bot's OpenCode configuration and database to `<data_dir>/engines/opencode/<bot id>/` (`OPENCODE_CONFIG`, `OPENCODE_DB`). Your own OpenCode configuration and logins are not changed. OpenCode still reads your global configuration, so global settings such as custom instructions apply to endpoint bots too.
- Deleting the bot removes its stored key and its OpenCode directory.
- The generated configuration also defines Hespa's MCP server with OpenCode's Code Mode turned off, so the model calls Hespa tools directly and they appear as `mcp__hespa__<tool>` in the timeline, permission rules and statistics. The server's token is passed in the environment (`HESPA_MCP_BEARER_TOKEN`), not written to the file.

## Troubleshooting

- **`hespa doctor`** reports whether OpenCode was found and, with the daemon running, checks every endpoint bot: reachable or not, the number of models, and whether the bot's model is listed and supports tool calling.
- **"rejected the request (HTTP 401)"**: the key is wrong or missing. Replace it with `hespa bot update <bot> --api-key-stdin` or in Edit Bot.
- **The model answers but never edits files**: the model probably lacks tool calling. Pick a model without the warning.
- **Container sandbox**: endpoint bots do not run in the [container sandbox](container-sandbox.md) yet; turn it off for them.
