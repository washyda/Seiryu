-- Track subscription ownership, user-customized metadata lock, and synced file manifest

ALTER TABLE tasks ADD COLUMN subscription_id TEXT REFERENCES subscriptions(id) ON DELETE SET NULL;
ALTER TABLE tasks ADD COLUMN cron_locked INTEGER NOT NULL DEFAULT 0;

CREATE INDEX IF NOT EXISTS idx_tasks_subscription_id ON tasks(subscription_id);

CREATE TABLE IF NOT EXISTS subscription_files (
    subscription_id TEXT NOT NULL REFERENCES subscriptions(id) ON DELETE CASCADE,
    rel_path        TEXT NOT NULL,
    PRIMARY KEY (subscription_id, rel_path)
);

CREATE INDEX IF NOT EXISTS idx_subscription_files_rel_path ON subscription_files(rel_path);
