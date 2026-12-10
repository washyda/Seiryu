-- Qinglong parity features: subscriptions, login_logs, api_apps

CREATE TABLE IF NOT EXISTS subscriptions (
    id           TEXT PRIMARY KEY,
    name         TEXT NOT NULL,
    url          TEXT NOT NULL,
    sub_type     TEXT NOT NULL DEFAULT 'file',  -- 'file' | 'repo'
    branch       TEXT NOT NULL DEFAULT '',
    whitelist    TEXT NOT NULL DEFAULT '',      -- regex filter for repo files
    blacklist    TEXT NOT NULL DEFAULT '',      -- regex exclude for repo files
    proxy_url    TEXT NOT NULL DEFAULT '',      -- optional GitHub proxy prefix
    cron_expr    TEXT,
    enabled      INTEGER NOT NULL DEFAULT 1,
    status       TEXT NOT NULL DEFAULT 'idle',  -- idle | syncing | success | failed
    last_sync_at TEXT,
    last_log     TEXT NOT NULL DEFAULT '',
    created_at   TEXT NOT NULL,
    updated_at   TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS login_logs (
    id         TEXT PRIMARY KEY,
    username   TEXT NOT NULL,
    ip         TEXT NOT NULL,
    user_agent TEXT NOT NULL DEFAULT '',
    status     TEXT NOT NULL,                   -- success | failed | rate_limited
    created_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_login_logs_created ON login_logs(created_at DESC);

CREATE TABLE IF NOT EXISTS api_apps (
    id            TEXT PRIMARY KEY,
    name          TEXT NOT NULL,
    client_id     TEXT NOT NULL UNIQUE,
    secret_hash   TEXT NOT NULL,
    token_prefix  TEXT NOT NULL,
    scopes        TEXT NOT NULL DEFAULT 'all',
    enabled       INTEGER NOT NULL DEFAULT 1,
    last_used_at  TEXT,
    created_at    TEXT NOT NULL,
    updated_at    TEXT NOT NULL
);
