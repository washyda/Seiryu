# Seiryu

Ultra-lightweight, single-binary, self-hosted script scheduler microkernel built in Rust (a lean alternative to Qinglong with a ~2–3 MB idle RSS footprint).

## Highlights

- **Single Binary Delivery**: Rust 2024 (`axum` + `tokio` + `sqlx` SQLite WAL) with the React 19 + Ant Design 5 + CodeMirror 6 SPA embedded via `rust-embed`. No external database, no bundled Nginx.
- **Zero Global Dependency Bloat**: Delegates scripts directly to Bun (with `--install=fallback` global binary caching — zero `node_modules` clutter) and system shell:
  - `.ts` / `.tsx` / `.mts` / `.js` / `.jsx` / `.mjs` / `.cjs` → `bun --install=fallback run <path>`
  - `.sh` / `.bash` → `bash` / `sh`
- **Qinglong Compatibility**:
  - Automatic header metadata parsing (`cron:`, `new Env('...')`, `// @cron`, `// @name`, `// @timeout`).
  - Git repository (`<owner>_<repo>[_<branch>]` alias convention with supporting library module copy) & single-file subscriptions with scheduled auto-sync.
  - Multi-account environment variable pool with per-key & default merge delimiters, plus `data/config.sh` export overlay.
  - Clean 9-section sidebar UI with light / dark / system themes synced to backend settings.
- **Non-blocking Async Process Management**: Real-time WebSocket stdout/stderr log streaming via one-time 30s tickets, 64 KiB single-line memory cap, bounded tail replay, per-task timeout enforcement, duplicate-run guard, and Unix process-group (`killpg`) termination.
- **Security & Notifications**: Argon2id + versioned JWT auth (password/username edits immediately revoke old tokens), RFC 6238 TOTP 2FA, dual-key (`ip` + `ip:username`) rate limiting, scoped OpenAPI (`sr_...`) application tokens, SMTP email (`lettre` over rustls) and Webhook notification channels.
- **One-Click Dependency GC**: Cleans Bun's global package cache (`bun pm cache rm`) and re-precaches enabled scripts using `Bun.Transpiler.scanImports()` without executing top-level script code.

## Quick Start (Podman / Docker)

```bash
podman-compose up -d
```

Open `http://localhost:5700` to initialize your admin account.

> **Container runtime note**: The image starts under `tini` (PID 1 zombie reaping). When started with container UID `0`, `/usr/local/bin/seiryu-entrypoint.sh` automatically updates non-matching ownership on `SEIRYU_DATA_DIR` and `BUN_INSTALL_CACHE_DIR` (without following symlinks) and drops privileges to `seiryu` (`10001:10001`) via `setpriv`. If you pass an explicit `--user` (or rootless Podman `--userns=keep-id`), `seiryu` launches directly as that UID/GID — ensure the mounted directories are writable by it.

### Environment Variables

| Variable | Default | Description |
| --- | --- | --- |
| `SEIRYU_HOST` | `0.0.0.0` | Bind address |
| `SEIRYU_PORT` | `5700` | Listen port |
| `SEIRYU_DATA_DIR` | `./data` | SQLite database, scripts, repos, logs, and `config.sh` |
| `BUN_INSTALL_CACHE_DIR` | `~/.bun/install/cache` | Persistent Bun dependency cache directory |
| `SEIRYU_JWT_SECRET` | Auto-generated in SQLite | Optional fixed HS256 JWT signing secret |
| `SEIRYU_CORS_ORIGINS` | *(empty — same-origin only)* | Optional comma-separated CORS origin allowlist |
| `SEIRYU_TRUSTED_PROXIES` | *(empty — ignore forwarded headers)* | Comma-separated trusted proxy IPs/CIDRs (e.g. `127.0.0.1/8,::1`); required behind Nginx/reverse proxies to resolve real client IPs from `X-Forwarded-For` / `X-Real-IP` |
| `SEIRYU_WORKER_THREADS` | `2` | Tokio async worker thread count |

For external host Nginx fronting (HTTPS & WebSocket upgrade), see [`deploy/nginx.example.conf`](./deploy/nginx.example.conf).

## Script Header Example

```ts
/*
cron: 12 8 * * *
new Env('每日签到示例')
*/
// @timeout: 120

console.log('Running task:', process.env.SEIRYU_TASK_NAME);
```
