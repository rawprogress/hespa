# syntax=docker/dockerfile:1.4
# Hespa Multi-Stage OCI Containerfile (Podman & Docker compatible)
#
# Targets:
#   - test    : Runs full Rust fmt, clippy (-D warnings), and workspace tests in clean Linux
#   - runtime : Minimal rootless production image serving the Hespa daemon + embedded Web PWA
#
# Examples:
#   podman build --target test -f Containerfile .
#   podman build --format docker -t hespa:staging -f Containerfile .

# ── Stage 1: Build embedded Web PWA assets ───────────────────────────────────
FROM node:22-bookworm-slim AS frontend
WORKDIR /src/crates/hespa-web/frontend

RUN corepack enable && corepack prepare pnpm@10 --activate

# Cache dependency install layer independently of source edits
COPY crates/hespa-web/frontend/package.json crates/hespa-web/frontend/pnpm-lock.yaml ./
RUN pnpm install --frozen-lockfile

COPY crates/hespa-web/frontend/ ./
RUN pnpm typecheck && pnpm build

# ── Stage 2: Rust toolchain + dependency warm-up ─────────────────────────────
FROM rust:1-slim-bookworm AS rust-base
WORKDIR /src

RUN apt-get update && apt-get install -y --no-install-recommends \
      ca-certificates \
      pkg-config \
      git \
    && rm -rf /var/lib/apt/lists/* \
    && rustup component add rustfmt clippy

COPY Cargo.toml Cargo.lock clippy.toml ./
COPY crates/ ./crates/
COPY --from=frontend /src/crates/hespa-web/assets/ ./crates/hespa-web/assets/

# ── Stage 3: Clean Linux CI verification target (`--target test`) ────────────
FROM rust-base AS test
RUN cargo fmt --all -- --check \
 && cargo clippy --workspace --all-targets -- -D warnings \
 && cargo test --workspace --locked

# ── Stage 4: Optimized release build ─────────────────────────────────────────
FROM rust-base AS builder
RUN cargo build --release --locked -p hespa-cli \
 && strip /src/target/release/hespa

# ── Stage 5: Minimal rootless runtime image ──────────────────────────────────
FROM debian:bookworm-slim AS runtime

RUN apt-get update && DEBIAN_FRONTEND=noninteractive apt-get upgrade -y --no-install-recommends \
    && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
      ca-certificates \
      curl \
      git \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --system --gid 10001 hespa \
    && useradd --system --uid 10001 --gid hespa --home-dir /data --create-home --shell /usr/sbin/nologin hespa \
    && mkdir -p /data /config \
    && chown -R hespa:hespa /data /config

COPY --from=builder /src/target/release/hespa /usr/local/bin/hespa

ENV HESPA_DATA_DIR=/data \
    HESPA_CONFIG=/config/config.toml \
    HESPA_BIND=0.0.0.0:7420

VOLUME ["/data", "/config"]
EXPOSE 7420

USER 10001:10001
WORKDIR /data

HEALTHCHECK --interval=15s --timeout=5s --start-period=10s --retries=3 \
  CMD curl -fsS http://127.0.0.1:7420/health || exit 1

ENTRYPOINT ["/usr/local/bin/hespa", "daemon", "run"]
