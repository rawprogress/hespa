# ADR 0002: One daemon owns all state

**Status:** Accepted

## Context

Hespa has many clients (TUI, CLI, Web PWA, chat bridges, editors, remote hosts) and
long-running background work (jobs, autopilot, loops). Letting each client open the
databases invites lock contention, partial writes and divergent views.

## Decision

A single daemon process owns `hespa.db` and `memory.db` (SQLite with WAL), protected by a
data-directory lock. Every client goes through the WebSocket protocol; none opens SQLite
directly. Events carry a per-session sequence number so clients can replay what they
missed.

## Consequences

- One writer, consistent state, and the same view in every client at the same time.
- Background work continues when no client is connected.
- Every feature needs protocol frames; the protocol is versioned and extended with
  defaults and feature flags (see [Wire protocol](../../reference/protocol.md)).
