# Hespa — Project Guidelines for AI Agents

Hespa is an **open-source, general-purpose Rust agent harness** built for all developers. Follow these project-level rules strictly in every task.

## 1. Open-Source Generality (Zero Personal Coupling)
- **Never hardcode personal paths, personal projects, local start scripts, specific local model names, or machine-specific assumptions** anywhere in code, defaults, config, UI, or docs.
- Keep every feature **domain-agnostic and portable** across macOS and Linux (works equally for Rust, TypeScript, Python, game dev, DevOps, etc.).
- Data lives inside Hespa's standard OS data directory (`<data_dir>`) by default; custom directories must be opt-in via `config.toml` or environment variables.
- Any optional external tooling (e.g. `claude`, `codex`, `gemini`, `gh`, `tailscale`, `yt-dlp`, `ffmpeg`, `whisper-cli`) must be **auto-detected at runtime via `PATH`** with clean fallbacks — never a hard runtime dependency.
- Any optional local LLM integration must use a **generic OpenAI-compatible HTTP endpoint** (`base_url`, `model`, optional `api_key`) compatible with Ollama, oMLX, LM Studio, vLLM, llama.cpp, or cloud APIs.

## 2. Core Architectural Invariants
See [CONTRIBUTING.md](CONTRIBUTING.md) for full details:
- **Never touch or replace engine CLI system prompts or native tools** (`claude`, `codex`, `gemini`). Extend only via official surfaces (loopback `/mcp`, generated workspace files, hooks, permission bridge).
- **Single-owner daemon & single static binary**: the daemon owns SQLite (`hespa.db`, `memory.db`) and serves the embedded Web PWA (`crates/hespa-web/assets/`), WebSocket API, MCP server, and webhooks. TUI, CLI, Web PWA, and channel bridges never open SQLite directly.
- **Full TUI ↔ Web PWA ↔ CLI feature parity**: every user-facing feature added to the Web PWA MUST also be implemented natively in the Ratatui TUI (modals, slash commands, command menu, demo mode) and CLI. Never leave TUI behind the Web PWA.
- **Strict Rust lints**: `unsafe_code = "forbid"`, zero `.unwrap()` / `.expect()` in non-test code, zero `await_holding_lock`, zero clippy warnings (`-D warnings`).

## 3. Product & UX Direction
- **Free autonomous execution**: never add cost caps, spending throttles, or artificial run blockers. Autonomous coding flows run freely with `bypassPermissions` when configured by the user.
- **No Arena / Race-Mode**: do not build multi-agent race/arena comparison modes.
- **Visual design**: strictly **Linear/Vercel Neutral** (Dark default + Light toggle + custom TOML themes in TUI). No Pastel-Goth or novelty themes anywhere.
- **Web PWA stack**: React + TypeScript + Vite + Tailwind CSS v4 + shadcn/ui in `crates/hespa-web/frontend/`, compiled statically into `crates/hespa-web/assets/` and embedded into the single `hespa` binary.
