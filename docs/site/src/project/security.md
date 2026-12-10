# Security

Hespa runs agents that can execute code on your machine, so its defaults are
conservative where it matters and explicit everywhere else. The full security model and
threat model are in
[SECURITY.md](https://github.com/rawprogress/hespa/blob/main/SECURITY.md); this page
summarizes it.

## Highlights

- **Authenticated daemon.** Every client presents a 256-bit token (`<data_dir>/auth.token`,
  mode `0600`) or a revocable browser device session; browser connections also pass an
  `Origin` check. The data directory is owner-only.
- **No credential scraping.** Hespa never reads engine credential files or OS keychains.
  Chat and push tokens come from environment variables, `secret_cmd` or a `0600`
  `secrets.env`, never from `config.toml`.
- **Allowlisted environments.** Engines, sandboxes and shell commands start from an empty
  environment plus an allowlist; daemon secrets and `HESPA_*` variables are never
  inherited.
- **Per-session MCP tokens** that are revoked when the session ends, on a loopback-only
  endpoint.
- **Fail-closed sandbox.** Bots can run in a hardened `docker`/`podman` container; if the
  runtime is missing, the bot does not fall back to the host.
- **Untrusted input.** Turns that ingest outside content cannot write memory, write
  scratchpads or run agent-written host commands, and autopilot work born from them is
  never shipped or merged without approval.
- **Guard hooks** run before every tool call, also in `bypassPermissions`.
- **Signed updates.** Releases are verified with a minisign signature before they are
  installed, and a failing update rolls back.
- **No telemetry.** The only network call Hespa makes on its own is the opt-out update
  check.

## Reporting a vulnerability

Please report vulnerabilities privately as described in
[SECURITY.md](https://github.com/rawprogress/hespa/blob/main/SECURITY.md), not in public
issues.
