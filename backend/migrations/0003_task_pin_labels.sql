-- Add Qinglong-style task pinning and labels

ALTER TABLE tasks ADD COLUMN pinned INTEGER NOT NULL DEFAULT 0;
ALTER TABLE tasks ADD COLUMN labels TEXT NOT NULL DEFAULT '';
