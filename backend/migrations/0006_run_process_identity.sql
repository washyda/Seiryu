-- Linux boot ID and process start ticks disambiguate a reused numeric PID.
ALTER TABLE task_runs ADD COLUMN process_identity TEXT;
