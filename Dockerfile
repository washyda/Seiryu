# syntax=docker/dockerfile:1

# --- Stage 1: Build React + Ant Design 5 SPA ---
FROM node:24-bookworm-slim AS web-builder
WORKDIR /src/web
COPY web/package.json web/package-lock.json ./
RUN --mount=type=cache,target=/root/.npm \
    npm ci --no-audit --no-fund --legacy-peer-deps
COPY web/ ./
RUN npm run build

# --- Stage 2: Build single Rust binary (embeds /src/web/dist via rust-embed) ---
FROM rust:bookworm AS rust-builder
WORKDIR /src/backend
COPY backend/Cargo.toml backend/Cargo.lock* ./
COPY backend/migrations ./migrations
COPY backend/src ./src
COPY --from=web-builder /src/web/dist /src/web/dist
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    --mount=type=cache,target=/src/backend/target \
    cargo build --release \
    && cp /src/backend/target/release/seiryu /tmp/seiryu

# --- Stage 3: Ultra-lean runtime (NO Nginx, NO Python; only tini + seiryu + bun) ---
FROM docker.io/oven/bun:slim AS bun-bin

FROM debian:bookworm-slim AS runtime
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates bash git tini tzdata \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --system --gid 10001 seiryu \
    && useradd --system --uid 10001 --gid seiryu --home-dir /app --shell /usr/sbin/nologin seiryu

COPY --from=rust-builder /tmp/seiryu /usr/local/bin/seiryu
COPY --from=bun-bin /usr/local/bin/bun /usr/local/bin/bun
COPY deploy/entrypoint.sh /usr/local/bin/seiryu-entrypoint.sh

WORKDIR /app
RUN chmod 0755 /usr/local/bin/seiryu-entrypoint.sh \
    && mkdir -p /app/data /cache/bun \
    && chown -R seiryu:seiryu /app /cache/bun

ENV HOME=/app \
    SEIRYU_HOST=0.0.0.0 \
    SEIRYU_PORT=5700 \
    SEIRYU_DATA_DIR=/app/data \
    BUN_INSTALL_CACHE_DIR=/cache/bun \
    TZ=Asia/Shanghai

VOLUME ["/app/data", "/cache/bun"]
EXPOSE 5700

ENTRYPOINT ["/usr/bin/tini", "--", "/usr/local/bin/seiryu-entrypoint.sh"]
