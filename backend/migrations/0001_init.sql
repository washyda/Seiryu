-- Seiryu initial schema (SQLite WAL + foreign_keys = ON)

CREATE TABLE IF NOT EXISTS tasks (
    id               TEXT PRIMARY KEY,
    name             TEXT NOT NULL,
    script_path      TEXT NOT NULL UNIQUE,
    runtime          TEXT NOT NULL,
    cron_expr        TEXT,
    enabled          INTEGER NOT NULL DEFAULT 1,
    timeout_secs     INTEGER NOT NULL DEFAULT 300,
    precache_status  TEXT NOT NULL DEFAULT 'idle',
    precache_error   TEXT,
    last_run_id      TEXT,
    last_status      TEXT,
    last_duration_ms INTEGER,
    last_run_at      TEXT,
    next_run_at      TEXT,
    created_at       TEXT NOT NULL,
    updated_at       TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS task_runs (
    id           TEXT PRIMARY KEY,
    task_id      TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    trigger_type TEXT NOT NULL,
    status       TEXT NOT NULL,
    pid          INTEGER,
    exit_code    INTEGER,
    started_at   TEXT NOT NULL,
    finished_at  TEXT,
    duration_ms  INTEGER,
    log_path     TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_task_runs_task_started ON task_runs(task_id, started_at DESC);
CREATE INDEX IF NOT EXISTS idx_task_runs_started      ON task_runs(started_at DESC);

CREATE TABLE IF NOT EXISTS env_vars (
    id         TEXT PRIMARY KEY,
    key        TEXT NOT NULL,
    value      TEXT NOT NULL,
    remark     TEXT NOT NULL DEFAULT '',
    enabled    INTEGER NOT NULL DEFAULT 1,
    sort_order INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_env_vars_key_order ON env_vars(key, sort_order, created_at);

CREATE TABLE IF NOT EXISTS env_merge_rules (
    key       TEXT PRIMARY KEY,
    delimiter TEXT NOT NULL DEFAULT '&'
);

CREATE TABLE IF NOT EXISTS settings (
    key        TEXT PRIMARY KEY,
    value      TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS users (
    id            TEXT PRIMARY KEY,
    username      TEXT NOT NULL UNIQUE,
    password_hash TEXT NOT NULL,
    created_at    TEXT NOT NULL,
    updated_at    TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS notification_channels (
    id          TEXT PRIMARY KEY,
    name        TEXT NOT NULL,
    kind        TEXT NOT NULL,
    enabled     INTEGER NOT NULL DEFAULT 1,
    on_success  INTEGER NOT NULL DEFAULT 0,
    on_failure  INTEGER NOT NULL DEFAULT 1,
    config_json TEXT NOT NULL,
    created_at  TEXT NOT NULL,
    updated_at  TEXT NOT NULL
);
