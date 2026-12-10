# ADR 0007: Documentation as an mdBook with generated references

**Status:** Accepted

## Context

The README had grown into a single long page covering installation, every feature, the
configuration and the full command list. Reference material drifted from the code.

## Decision

User documentation lives in `docs/site/` as an [mdBook](https://rust-lang.github.io/mdBook/)
(a single Rust binary, no Node.js needed) and is published to GitHub Pages from `main`.
Reference pages that can be derived from code are generated: the CLI reference from the
clap definitions, and the configuration references from the committed JSON Schemas.
Tests compare the committed pages with a fresh render, so `make check` fails when they
are stale, and a test checks that every relative link resolves. The README is a short
overview that links into the book.

## Consequences

- `./scripts/gen-docs.sh` regenerates the reference pages after CLI or config changes.
- Feature pull requests update the relevant guide or concept page instead of the README.
