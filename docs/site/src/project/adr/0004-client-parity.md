# ADR 0004: Every feature in TUI, Web PWA and CLI

**Status:** Accepted

## Context

People use Hespa from a terminal, a browser, a phone and scripts. Features that exist in
only one client fragment the experience and make automation impossible.

## Decision

Every user-facing feature ships in the TUI (views, modals, slash commands, command menu
and demo mode), the Web PWA and the CLI in the same change. Chat bridges get the subset
that makes sense in chat (prompts, `/needs`, `/stop`).

## Consequences

- Pull requests are larger, but nothing is left behind and every feature is scriptable.
- The TUI demo mode doubles as a visual test of each feature.
