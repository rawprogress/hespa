# Free End-to-End CI/CD Workflow Blueprint (Podman + Local Staging + Rollback)

This document describes the complete **5-stage Dev → Test → CI → Staging → Production** workflow used by Hespa — designed to be **100% free** (open-source tooling only) and reusable as a blueprint for any project.

## The 3 Isolated Environments

| Environment | Purpose | Port | Data / State |
|---|---|---|---|
| **Dev** | Feature branch / Git worktree | — | Local workspace only |
| **Staging** | Isolated pre-release verification | `7421` (local) or Staging host | Ephemeral temp dir / Staging volume — **never touches Production** |
| **Production** | Live daily daemon / server | `7420` | Live OS data dir / Quadlet volume, with automatic backup + rollback |

---

## Stage-by-Stage Workflow

### Stage 1 — Isolated Development (`Dev`)
- Never edit directly on `main`. Work on a feature branch (`feat/...`, `fix/...`) or an isolated Git worktree.
- Repository configuration lives in [`.hespa.toml`](../.hespa.toml) (worktree symlinks, default quality gates, concurrency, isolated preview command) and [`Containerfile`](../Containerfile) (exact build & runtime toolchain).

### Stage 2 — Local CI & Container Verification (`Pre-PR`)
Run the exact same checks locally before opening a PR:

```bash
# Fast host check (Web PWA typecheck + build, rustfmt, clippy -D warnings, cargo test)
make check

# Full clean-room Linux build + tests + container smoke test (uses Podman, falls back to Docker)
make container-check

# Same + Trivy HIGH/CRITICAL vulnerability scan
make container-scan
```

### Stage 3 — Automated CI Pipeline (`Pull Request → Merge Gate`)
Every Pull Request runs [`.github/workflows/ci.yml`](../.github/workflows/ci.yml):
1. `check` — `rustfmt`, `clippy -D warnings`, and `cargo test --workspace` on Linux & macOS.
2. `frontend` — `pnpm typecheck`, `pnpm build`, and embedded asset freshness check.
3. `container` — Rootless **Podman** build of `Containerfile`, loopback `/health` + Web PWA smoke test, and **Trivy** vulnerability scan (`HIGH,CRITICAL`).

### Stage 4 — Isolated Staging & Smoke Tests (`Staging`)
Verify the real release binary without risking your running production daemon or SQLite database:

```bash
# Automated smoke test on :7421 with an isolated temporary data dir (cleans up automatically)
make stage

# Keep Staging running on http://127.0.0.1:7421/ for interactive browser & TUI testing
make stage-up
```

### Stage 5 — Controlled Production Promotion & Rollback (`Production`)
Once Staging is green:

```bash
# 1. Local Promotion: backs up current binary (hespa.prev) + SQLite DB, installs release,
#    restarts daemon, verifies /health — automatically rolls back if health check fails.
make promote           # or: make promote-offline

# Manual instant rollback to the previous binary at any time:
make rollback
```

For tagged releases (`git tag v0.4.1 && git push --tags`), [`.github/workflows/release.yml`](../.github/workflows/release.yml) builds macOS + Linux archives (binary, shell completions, man pages; packaged by [`scripts/package-release.sh`](../scripts/package-release.sh)) for `aarch64`/`x86_64` macOS, glibc Linux and fully static musl Linux, a Homebrew formula `hespa.rb` (rendered from [`packaging/homebrew/hespa.rb.in`](../packaging/homebrew/hespa.rb.in)), a CycloneDX SBOM (`hespa-<tag>-sbom.cdx.json`, via `cargo-cyclonedx`), a signed `SHA256SUMS.txt` covering all of them, and GitHub build provenance + SBOM attestations for the archives (`gh attestation verify <archive> --repo <owner>/<repo>`) **and** pushes a Trivy-scanned OCI image via Podman to **GitHub Container Registry (`ghcr.io`)**.

---

## Two 100% Free Hosting Options

### Option A — GitHub Free + GHCR (Recommended for Open Source)
- **Public repos:** Unlimited GitHub Actions minutes (Linux + macOS) + free GHCR container images + free GitHub Releases.
- **Private repos:** 2,000 Linux Actions minutes/month free (or attach a free self-hosted Linux runner).

### Option B — 100% Self-Hosted Internal Stack (Zero Cloud Dependency)
For private internal company projects on your own Linux server:
1. **Git + CI + Registry:** **Forgejo** (lightweight MIT/GPL fork of Gitea — includes Git hosting, PRs, OCI Container Registry, and **Forgejo Actions**, which executes standard `.github/workflows/*.yml` files directly).
2. **Container Runtime:** **Rootless Podman** (`podman build`, `podman run`, `trivy` scan).
3. **Staging & Production Deployment:** **Podman Quadlets** — see [`deploy/podman/hespa.container`](../deploy/podman/hespa.container) for a drop-in rootless `systemd` unit with health checks, dropped capabilities, and 1-command tag rollback.
