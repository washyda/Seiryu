# syntax=docker/dockerfile:1

# --- Stage 1: Build React + Ant Design 5 SPA ---
FROM node:24-bookworm-slim AS web-builder
WORKDIR /src/web
COPY web/package.json web/package-lock.json* ./
RUN npm install --no-audit --no-fund --legacy-peer-deps
COPY web/ ./
RUN npm run build

# --- Stage 2: Build single Rust binary (embeds /src/web/dist via rust-embed) ---
FROM rust:bookworm AS rust-builder
WORKDIR /src/backend
COPY backend/Cargo.toml backend/Cargo.lock* ./
COPY backend/migrations ./migrations
COPY backend/src ./src
COPY --from=web-builder /src/web/dist /src/web/dist
RUN cargo build --release

# --- Stage 3: Ultra-lean runtime (NO Nginx, NO Python; only seiryu + bun) ---
FROM oven/bun:slim AS bun-bin

FROM debian:bookworm-slim AS runtime
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates bash git tzdata \
    && rm -rf /var/lib/apt/lists/*

COPY --from=rust-builder /src/backend/target/release/seiryu /usr/local/bin/seiryu
COPY --from=bun-bin /usr/local/bin/bun /usr/local/bin/bun

WORKDIR /app
RUN mkdir -p /app/data /cache/bun

ENV SEIRYU_HOST=0.0.0.0 \
    SEIRYU_PORT=5700 \
    SEIRYU_DATA_DIR=/app/data \
    BUN_INSTALL_CACHE_DIR=/cache/bun \
    TZ=Asia/Shanghai

VOLUME ["/app/data", "/cache/bun"]
EXPOSE 5700

ENTRYPOINT ["/usr/local/bin/seiryu"]
