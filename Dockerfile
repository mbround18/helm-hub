# syntax=docker/dockerfile:1
# Build with: DOCKER_BUILDKIT=1 docker build [OPTIONS] .

# ━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━
# Stage 1 — Frontend build
#   Node 26 Alpine: install dependencies, run Vite production build.
# ━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━
FROM node:26-alpine AS frontend-builder

RUN npm install -g pnpm@10

WORKDIR /app

ARG VITE_FARO_URL
ARG VITE_OTEL_COLLECTOR_ENDPOINT
ENV VITE_FARO_URL=$VITE_FARO_URL
ENV VITE_OTEL_COLLECTOR_ENDPOINT=$VITE_OTEL_COLLECTOR_ENDPOINT

# Restore dependencies in a separate layer so they are cached unless
# package.json / lockfile change.
COPY frontend/package.json frontend/pnpm-lock.yaml ./frontend/
COPY package.json pnpm-lock.yaml pnpm-workspace.yaml ./
RUN --mount=type=cache,target=/root/.pnpm-store \
    pnpm install --frozen-lockfile

COPY frontend/ ./frontend/

RUN --mount=type=cache,target=/root/.pnpm-store \
    pnpm -r build
# Output: /app/frontend/dist


# ━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━
# Stage 2a — Rust dependency cache (cargo-chef planner)
#   Compute a recipe.json that captures only the dependency fingerprint.
#   This layer is invalidated only when Cargo.toml / Cargo.lock change.
# ━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━
FROM rust:1.100-slim-bookworm AS rust-planner

RUN cargo install cargo-chef --locked

WORKDIR /app
COPY backend/ .
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    cargo chef prepare --recipe-path recipe.json


# ━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━
# Stage 2b — Rust dependency cook
#   Builds and caches all transitive dependencies using the recipe.
#   libsqlite3-sys uses the "bundled" feature so no host sqlite3-dev needed.
# ━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━
FROM rust:1.100-alpine AS rust-cacher

RUN apk add --no-cache build-base pkgconf libpq-dev
# Link dynamically against musl so libpq can come from the runtime image.
ENV RUSTFLAGS="-C target-feature=-crt-static"

RUN cargo install cargo-chef --locked

WORKDIR /app
COPY --from=rust-planner /app/recipe.json recipe.json
RUN cargo chef cook --release --recipe-path recipe.json


# ━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━
# Stage 2c — Rust test runner
#   Runs the full test suite. If tests fail, the build fails immediately.
#   This stage can be skipped during development with:
#     docker build --target backend-builder -t helm-hub-dev
# ━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━
FROM rust:1.100-alpine AS backend-tester

RUN apk add --no-cache build-base pkgconf libpq-dev
# Link dynamically against musl so libpq can come from the runtime image.
ENV RUSTFLAGS="-C target-feature=-crt-static"

WORKDIR /app

# Pull in the pre-built dependency cache
COPY --from=rust-cacher /app/target target
COPY --from=rust-cacher /usr/local/cargo /usr/local/cargo

COPY backend/ .

# Run all tests — this stage fails if any test fails
# Including:
#   • Unit tests (src/**/*.rs)
#   • Integration tests (tests/**/*.rs)
#   • Doc tests
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=target \
    cargo test --release

# Run clippy to catch potential bugs
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=target \
    cargo clippy --all-targets --all-features -- -D warnings


# ━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━
# Stage 2d — Rust application build
#   Only this layer is rebuilt when application source changes.
# ━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━
FROM rust:1.100-alpine AS backend-builder

RUN apk add --no-cache build-base pkgconf libpq-dev
# Link dynamically against musl so libpq can come from the runtime image.
ENV RUSTFLAGS="-C target-feature=-crt-static"

WORKDIR /app

# Pull in the pre-built dependency cache
COPY --from=rust-cacher /app/target target
COPY --from=rust-cacher /usr/local/cargo /usr/local/cargo

COPY backend/ .
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    cargo build --release --bin helm-hub
# Output: /app/target/release/helm-hub

# ━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━
# Stage 3 — Runtime image
#   Alpine + ClamAV daemon + freshclam + tini. Alpine rather than Debian
#   because Debian's clamav pulls in libxml2/util-linux/ncurses releases with
#   unfixed HIGH/CRITICAL CVEs; the Alpine equivalents are patched.
#   The bundled SQLite in the Rust binary requires only musl (already present).
# ━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━
FROM alpine:3.25 AS runtime

# ── System packages ───────────────────────────────────────────────────────────
# Create the service users first, with the UIDs/GIDs the earlier Debian image
# used (helmhub 995, clamav 996), so files already on the /data volume keep
# matching owners. The clamav package reuses an existing clamav user.
RUN addgroup -S -g 996 clamav \
    && adduser -S -D -H -u 996 -G clamav -h /var/lib/clamav -s /sbin/nologin clamav \
    && addgroup -S -g 995 helmhub \
    && adduser -S -D -H -u 995 -G helmhub -s /sbin/nologin helmhub \
    && addgroup helmhub clamav

# Upgrade the base first so every rebuild picks up Alpine security fixes.
RUN apk upgrade --no-cache \
    && apk add --no-cache \
    # ClamAV engine + daemon + auto-updater
    clamav \
    clamav-daemon \
    freshclam \
    # Lightweight init — handles signal forwarding and zombie reaping
    tini \
    # TLS certificates (freshclam contacts the update mirrors over HTTPS)
    ca-certificates \
    # PostgreSQL client library (diesel "postgres" feature links libpq)
    libpq \
    # Rust runtime unwinder
    libgcc \
    # entrypoint.sh is a bash script
    bash

# ── ClamAV configuration ──────────────────────────────────────────────────────
#
# Drop the packaged values for the settings that matter in a container (set
# or commented out) and append ours; everything else stays at its default.
RUN sed -i -E \
    -e '/^#?(LocalSocket|LocalSocketMode|LocalSocketGroup|TCPSocket|LogFile|LogVerbose|Foreground) /d' \
    /etc/clamav/clamd.conf \
    && printf '%s\n' \
    # Unix socket path — must match CLAMD_SOCKET env var in the Rust service
    'LocalSocket /var/run/clamav/clamd.ctl' \
    # Allow connections from the clamav group (our Rust binary's user is in it)
    'LocalSocketMode 660' \
    'LocalSocketGroup clamav' \
    # Log to the foreground process stream; no TCP socket, no log file
    'LogVerbose yes' \
    # Do not detach (we manage the process directly)
    'Foreground yes' \
    >> /etc/clamav/clamd.conf

# freshclam.conf: remove file logging and let the CLI write to stdout
RUN sed -i -E -e '/^#?(UpdateLogFile|Foreground) /d' /etc/clamav/freshclam.conf \
    && echo 'Foreground yes' >> /etc/clamav/freshclam.conf

# ── App user & directories ────────────────────────────────────────────────────
#
# The Rust binary runs as "helmhub" (created above) which is in the "clamav"
# group so it can open the Unix socket (mode 660, group clamav).
RUN mkdir -p \
    /app \
    /data/charts \
    /tmp/helm-uploads \
    /var/run/clamav \
    && chown clamav:clamav /var/run/clamav \
    && chmod 775 /var/run/clamav \
    && chown helmhub:helmhub /data/charts /tmp/helm-uploads /app

# ── Copy artefacts ────────────────────────────────────────────────────────────
COPY --from=backend-builder /app/target/release/helm-hub /app/helm-hub
COPY --from=frontend-builder /app/frontend/dist /app/static

# ── Entrypoint script ─────────────────────────────────────────────────────────
COPY entrypoint.sh /app/entrypoint.sh
RUN chmod +x /app/entrypoint.sh

# ── Runtime defaults ──────────────────────────────────────────────────────────
ENV DATABASE_URL=/data/helm-hub.db \
    CHARTS_STORAGE_PATH=/data/charts \
    TEMP_UPLOAD_DIR=/tmp/helm-uploads \
    CLAMD_SOCKET=/var/run/clamav/clamd.ctl \
    CLAMAV_ENABLED=true \
    HOST=0.0.0.0 \
    PORT=3000 \
    MGMT_PORT=9090 \
    RUST_LOG=helm_hub_backend=info,tower_http=info

EXPOSE 3000 9090

# tini as PID 1 — forwards signals and reaps zombie processes created when
# we background clamd in the entrypoint.
ENTRYPOINT ["/sbin/tini", "--", "/app/entrypoint.sh"]
CMD ["/app/helm-hub"]
