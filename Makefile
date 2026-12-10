.PHONY: help check e2e it-channels container-check container-scan stage stage-up promote promote-offline rollback release-patch release-minor release-tag

help: ## Show available Dev -> Test -> Staging -> Prod workflow targets
	@grep -E '^[a-zA-Z0-9_-]+:.*?## ' $(MAKEFILE_LIST) | awk 'BEGIN {FS = ":.*?## "}; {printf "  \033[36m%-18s\033[0m %s\n", $$1, $$2}'

check: ## Stage 2: Run full local CI (Web PWA build + fmt + clippy -D warnings + workspace tests)
	@./scripts/workflow.sh check

e2e: ## Web PWA Playwright smoke suite (desktop + mobile) against replay daemons; E2E_ARGS="--project desktop"
	@./scripts/workflow.sh e2e $(E2E_ARGS)

.PHONY: upgrade-smoke
upgrade-smoke: ## Stage 2/3: Previous signed release -> current build on one scratch data dir; UPGRADE_ARGS="--from v0.4.3 | --db <path>"
	@./scripts/upgrade-smoke.sh $(UPGRADE_ARGS)

it-channels: ## Stage 2 (opt-in): Matrix, Email and Signal bridges against real servers in Podman/Docker
	cargo test -p hespa-channels --lib real_server:: -- --ignored --test-threads=1

container-check: ## Stage 2/3: Build & test cleanly in Podman (or Docker) + container smoke test
	@./scripts/workflow.sh container-check

container-scan: ## Stage 2/3: Podman build + smoke test + Trivy HIGH/CRITICAL vulnerability scan
	@./scripts/workflow.sh container-check --scan

stage: ## Stage 4: Launch isolated Staging on :7421 (temp DB), run smoke tests, clean up
	@./scripts/workflow.sh stage

stage-up: ## Stage 4: Launch isolated Staging on :7421 and keep running for interactive testing
	@./scripts/workflow.sh stage --keep

promote: ## Stage 5: Backup binary & SQLite DB, install release, verify /health (auto-rollback on fail)
	@./scripts/workflow.sh promote

promote-offline: ## Stage 5: Same as promote using Cargo offline cache (--offline --locked)
	@./scripts/workflow.sh promote --offline

rollback: ## Stage 5: Roll back ~/.cargo/bin/hespa to hespa.prev and restart daemon
	@./scripts/workflow.sh rollback

release-patch: ## Release: bump PATCH version, move CHANGELOG [Unreleased] into it, commit on release/vX.Y.Z
	@./scripts/workflow.sh release-prepare patch

release-minor: ## Release: bump MINOR version (only for breaking protocol/config changes or milestones)
	@./scripts/workflow.sh release-prepare minor

release-tag: ## Release: on up-to-date main, tag vX.Y.Z from Cargo.toml and push (triggers signed release)
	@./scripts/workflow.sh release-tag
