# ADR 0003: Ship one static binary with the Web PWA embedded

**Status:** Accepted

## Context

Agent tooling is often split across runtimes (a Node server, a Python worker, an Electron
app), which makes installation, updates and security review harder.

## Decision

`hespa` is one Rust binary containing the daemon, the TUI, the CLI, the chat bridges, the
ACP server, the OS service installer and the Web PWA. The PWA is built with Vite into
static assets that are committed to the repository and embedded at compile time, so
building Hespa needs no Node.js toolchain.

## Consequences

- Installation is one download with a signature check; self-update swaps one file and
  can roll back.
- Frontend changes must rebuild and commit the assets; CI checks they are current.
- Runtime dependencies are limited to what the user already has (engine CLIs, optional
  tools).
