use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Local, Utc};
use dashmap::DashMap;
use sqlx::SqlitePool;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use crate::api::subscriptions::execute_subscription_sync;
use crate::config::AppConfig;
use crate::core::parser::next_run_after;
use crate::core::runner::TaskRunner;
use crate::error::AppError;
use crate::models::{Subscription, Task};

enum ScheduledJob {
    Task(Task),
    Subscription(Subscription),
}

pub struct CronScheduler {
    pool: SqlitePool,
    config: Arc<AppConfig>,
    runner: Arc<TaskRunner>,
    active_subs: Arc<DashMap<String, ()>>,
    reload_notify: Arc<Notify>,
    shutdown: CancellationToken,
}

impl CronScheduler {
    pub fn new(
        pool: SqlitePool,
        config: Arc<AppConfig>,
        runner: Arc<TaskRunner>,
        active_subs: Arc<DashMap<String, ()>>,
        shutdown: CancellationToken,
    ) -> Self {
        Self {
            pool,
            config,
            runner,
            active_subs,
            reload_notify: Arc::new(Notify::new()),
            shutdown,
        }
    }

    /// Triggers an immediate hot reload of the schedule without restarting the process.
    pub fn reload(&self) {
        self.reload_notify.notify_one();
    }

    pub fn start(self: Arc<Self>) {
        let sched = Arc::clone(&self);
        tokio::spawn(async move {
            sched.run_loop().await;
        });

        let cleaner = Arc::clone(&self);
        tokio::spawn(async move {
            cleaner.log_retention_loop().await;
        });
    }

    async fn run_loop(&self) {
        tracing::info!("Cron scheduler loop started");
        let mut last_fire_at: Option<DateTime<Local>> = None;

        loop {
            if self.shutdown.is_cancelled() {
                break;
            }

            let now = Local::now();
            let base = last_fire_at.map(|t| t.max(now)).unwrap_or(now);
            let scheduled = self.compute_upcoming(base).await;

            if scheduled.is_empty() {
                tokio::select! {
                    _ = self.shutdown.cancelled() => break,
                    _ = self.reload_notify.notified() => continue,
                }
            }

            let min_time = scheduled
                .iter()
                .map(|(_, dt)| *dt)
                .min()
                .expect("non-empty schedule");

            let wait_ms = (min_time - Local::now()).num_milliseconds().max(0) as u64;
            let sleep_fut = tokio::time::sleep(Duration::from_millis(wait_ms));

            tokio::select! {
                _ = self.shutdown.cancelled() => break,
                _ = self.reload_notify.notified() => {
                    tracing::debug!("Cron scheduler hot-reloaded");
                    continue;
                }
                _ = sleep_fut => {
                    let fire_now = Local::now();
                    let mut max_fired = last_fire_at;
                    for (job, scheduled_at) in scheduled {
                        if scheduled_at > fire_now + chrono::Duration::milliseconds(250) {
                            continue;
                        }
                        max_fired = Some(max_fired.map(|m| m.max(scheduled_at)).unwrap_or(scheduled_at));
                        match job {
                            ScheduledJob::Task(task) => {
                                // Prevent overlapping same-task cron execution if previous is still running
                                if self.runner.is_task_running(&task.id).is_some() {
                                    tracing::warn!(task = %task.name, "Skipping cron trigger because previous run is still active");
                                    continue;
                                }
                                let runner = Arc::clone(&self.runner);
                                tokio::spawn(async move {
                                    if let Err(e) = runner.spawn_run(task, "cron").await {
                                        tracing::error!(error = %e, "Failed to start scheduled task");
                                    }
                                });
                            }
                            ScheduledJob::Subscription(sub) => {
                                if self.active_subs.contains_key(&sub.id) {
                                    tracing::warn!(sub = %sub.name, "Skipping scheduled subscription sync because previous sync is still running");
                                    continue;
                                }
                                let pool = self.pool.clone();
                                let config = Arc::clone(&self.config);
                                let runner = Arc::clone(&self.runner);
                                let active_subs = Arc::clone(&self.active_subs);
                                let reload_notify = Arc::clone(&self.reload_notify);
                                tokio::spawn(async move {
                                    tracing::info!(subscription = %sub.name, "Starting scheduled subscription sync");
                                    match execute_subscription_sync(&pool, &config, &runner, &active_subs, &sub).await {
                                        Ok(synced) => {
                                            tracing::info!(
                                                subscription = %sub.name,
                                                synced_count = synced.len(),
                                                "Scheduled subscription sync succeeded"
                                            );
                                        }
                                        Err(AppError::Conflict(_)) => {
                                            tracing::warn!(
                                                subscription = %sub.name,
                                                "Skipping scheduled subscription sync because another sync acquired the lock"
                                            );
                                        }
                                        Err(e) => {
                                            tracing::error!(
                                                subscription = %sub.name,
                                                error = %e,
                                                "Scheduled subscription sync failed"
                                            );
                                        }
                                    }
                                    reload_notify.notify_one();
                                });
                            }
                        }
                    }
                    last_fire_at = max_fired;
                    // Brief yield so `Local::now()` advances past the current trigger instant
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            }
        }

        tracing::info!("Cron scheduler loop stopped");
    }

    async fn compute_upcoming(&self, now: DateTime<Local>) -> Vec<(ScheduledJob, DateTime<Local>)> {
        let mut upcoming = Vec::new();

        // 1. Scheduled tasks
        match sqlx::query_as::<_, Task>("SELECT * FROM tasks")
            .fetch_all(&self.pool)
            .await
        {
            Ok(tasks) => {
                for task in tasks {
                    let next_dt = if task.enabled != 0 {
                        task.cron_expr
                            .as_deref()
                            .filter(|s| !s.trim().is_empty())
                            .and_then(|expr| next_run_after(expr, now).ok().flatten())
                    } else {
                        None
                    };

                    let next_str = next_dt.map(|dt| dt.with_timezone(&Utc).to_rfc3339());
                    if task.next_run_at != next_str {
                        let _ = sqlx::query("UPDATE tasks SET next_run_at = ? WHERE id = ?")
                            .bind(&next_str)
                            .bind(&task.id)
                            .execute(&self.pool)
                            .await;
                    }

                    if let Some(dt) = next_dt {
                        upcoming.push((ScheduledJob::Task(task), dt));
                    }
                }
            }
            Err(e) => {
                tracing::error!(error = %e, "Failed to load tasks for scheduler");
            }
        }

        // 2. Scheduled subscriptions
        match sqlx::query_as::<_, Subscription>("SELECT * FROM subscriptions WHERE enabled = 1")
            .fetch_all(&self.pool)
            .await
        {
            Ok(subs) => {
                for sub in subs {
                    if let Some(dt) = sub
                        .cron_expr
                        .as_deref()
                        .filter(|s| !s.trim().is_empty())
                        .and_then(|expr| next_run_after(expr, now).ok().flatten())
                    {
                        upcoming.push((ScheduledJob::Subscription(sub), dt));
                    }
                }
            }
            Err(e) => {
                tracing::error!(error = %e, "Failed to load subscriptions for scheduler");
            }
        }

        upcoming
    }

    async fn log_retention_loop(&self) {
        let mut interval = tokio::time::interval(Duration::from_secs(3600));
        loop {
            tokio::select! {
                _ = self.shutdown.cancelled() => break,
                _ = interval.tick() => {
                    let _ = self.cleanup_expired_logs().await;
                }
            }
        }
    }

    async fn cleanup_expired_logs(&self) -> Result<(), sqlx::Error> {
        let days: i64 = sqlx::query_scalar::<_, String>(
            "SELECT value FROM settings WHERE key = 'log_retention_days'",
        )
        .fetch_optional(&self.pool)
        .await?
        .and_then(|v| v.parse::<i64>().ok())
        .unwrap_or(30);

        if days <= 0 {
            return Ok(());
        }

        let cutoff = (Utc::now() - chrono::Duration::days(days)).to_rfc3339();
        let old_runs: Vec<(String, String)> = sqlx::query_as(
            "SELECT id, log_path FROM task_runs WHERE status != 'running' AND started_at < ?",
        )
        .bind(&cutoff)
        .fetch_all(&self.pool)
        .await?;

        for (id, log_path) in old_runs {
            let abs = self.config.data_dir.join(&log_path);
            let _ = tokio::fs::remove_file(abs).await;
            let _ = sqlx::query("DELETE FROM task_runs WHERE id = ?")
                .bind(&id)
                .execute(&self.pool)
                .await;
        }
        Ok(())
    }
}
