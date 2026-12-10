# Container sandbox

Run a bot's engine CLI inside a throwaway Docker or Podman container instead of directly on the host. The container sees only the bot's workspace, has no Linux capabilities and limited processes and memory, and can run without network access. Use it for bots that read untrusted input (chat channels, GitHub issues, webhooks) or work on unfamiliar repositories.

## Prerequisites

- `docker` or `podman` on the daemon's `PATH`.
- A container image that contains the engine CLI the bot uses (`claude`, `codex`, `gemini`, `agy` or an ACP agent) and the tools your project needs (`git`, compilers, package managers). The default image name is `hespa-sandbox:latest`; Hespa does not build or pull it for you.
- Credentials the engine can use inside the container. Only the workspace is mounted, so a login stored in your home directory is not visible there; an API key passed as an environment variable works (create the bot with `--api-key-env ANTHROPIC_API_KEY`, see [Bots](../concepts/bots.md)).

## Steps

1. **Build an image.** A minimal example for a Claude Code bot working on a Node project:

   ```text
   # Containerfile.sandbox (example)
   FROM docker.io/library/node:22-bookworm
   RUN apt-get update && apt-get install -y --no-install-recommends git ca-certificates \
       && rm -rf /var/lib/apt/lists/*
   RUN npm install -g @anthropic-ai/claude-code
   ```

   ```bash
   podman build -t hespa-sandbox:latest -f Containerfile.sandbox .
   ```

2. **Enable the sandbox for the bot:**

   ```bash
   hespa bot sandbox coder podman                       # or docker
   hespa bot sandbox coder docker --image my-sandbox:1  # another image for this bot
   hespa bot sandbox coder podman --network-none        # no network inside the container
   hespa bot sandbox coder off                          # back to host execution
   ```

   TUI: `/sandbox`, or the sandbox field in the Edit Bot dialog. Web PWA: the sandbox setting in the bot editor. Set a default image for all bots with `sandbox_image = "my-sandbox:1"` in `config.toml`.

3. **Send the bot a message** and check that it works. If the runtime or image is missing, the turn fails with an error. Hespa never falls back to running on the host.

## What runs inside the container

Each engine process starts as `<runtime> run --rm -i` with:

| Setting | Value |
|---|---|
| Capabilities | `--cap-drop ALL`, `--security-opt no-new-privileges` |
| Limits | `--pids-limit 256`, `--memory 4g` |
| Mounts | The bot workspace at the same path (also the working directory); the per-session MCP config read-only |
| Network | Default network with `host.docker.internal` pointing at the host, or none with `--network-none` |
| Environment | Only the variable names Hespa passes explicitly (`-e KEY`), never the full host environment |
| User (rootless Podman on Linux) | `--userns=keep-id`, so files keep your user id |

Commands the daemon runs for a sandboxed bot also run in a one-shot container with the same image and flags: quality gates, job pre-checks, `.hespa.toml` `worktree_setup` and Evolution evaluation commands.

A sandboxed bot that creates another bot through the `bot_create` MCP tool can only create a sandboxed bot with the same settings.

## Limits

- The container isolates the engine, not the daemon. The daemon itself still runs `git` on the host for checkpoints, diffs and merges, with repository hooks and other code-running features disabled.
- With `--network-none` the engine cannot reach a cloud model API either. Use it only for setups that need no network access at all.
- Engine features that rely on files outside the workspace (global settings, user-level skills) are not available inside the container unless your image provides them.

## See also

- [Permissions](../concepts/permissions.md)
- [`hespa bot sandbox`](../reference/cli.md#hespa-bot-sandbox)
- [Security model](../project/security.md)
