# ADR 0006: Recover from limits instead of capping autonomous work

**Status:** Accepted

## Context

Unattended runs hit engine rate limits, daemon restarts and stalled turns. One answer is
to cap spending or turn counts; another is to make interruptions recoverable.

## Decision

Hespa does not cap cost or throttle agents. Instead it parks sessions until a reported
rate-limit reset, resumes work after restarts, and interrupts and continues stalled
turns, escalating to a person only after repeated failures. Users who want limits set
them in the engine or provider account.

## Consequences

- Overnight runs finish instead of stopping at an arbitrary budget.
- Escalation paths (Inbox, Needs you, notifications) must be reliable, because they are
  where a person re-enters the loop.
