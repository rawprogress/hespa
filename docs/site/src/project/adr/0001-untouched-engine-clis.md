# ADR 0001: Run official engine CLIs unmodified

**Status:** Accepted

## Context

Agent CLIs such as Claude Code, Codex and Gemini CLI ship carefully tuned system prompts,
native tools, skills, hooks, memory files and context compaction, and they change
quickly. A harness can either re-implement the agent loop against model APIs, patch the
CLIs, or drive them as they are.

## Decision

Hespa runs the official CLIs as unmodified subprocesses. It never passes a replacement
system prompt, never disables native tools, never bundles or patches a CLI, and never
reads their credentials. It extends them only through official surfaces: a loopback MCP
server, generated workspace files (instruction files, skills), hooks, and the engines'
permission and control protocols.

## Consequences

- Engine improvements reach Hespa users the day they ship, and a bot's workspace still
  works with the plain CLI.
- Hespa depends on the engines' machine interfaces (`stream-json`, `app-server`, ACP).
  Supported Claude Code versions are pinned to recorded replay fixtures and tested in CI.
- Features that would require changing an engine's internals are out of scope.
