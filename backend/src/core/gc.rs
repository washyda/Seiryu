use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::Utc;
use serde::{Deserialize, Serialize};
use sqlx::SqlitePool;
use tokio::process::Command;
use tokio::sync::RwLock;

const CACHE_SIZE_TTL: Duration = Duration::from_secs(30);

use crate::config::AppConfig;
use crate::core::runner::TaskRunner;
use crate::core::runtime::resolve_bun_bin;
use crate::error::{AppError, AppResult};
use crate::models::Task;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GcStatus {
    pub running: bool,
    pub phase: String,
    pub total_scripts: usize,
    pub precached_scripts: usize,
    pub failed_scripts: usize,
    pub last_run_at: Option<String>,
    pub last_error: Option<String>,
    pub freed_bytes: i64,
}

impl Default for GcStatus {
    fn default() -> Self {
        Self {
            running: false,
            phase: "idle".to_string(),
            total_scripts: 0,
            precached_scripts: 0,
            failed_scripts: 0,
            last_run_at: None,
            last_error: None,
            freed_bytes: 0,
        }
    }
}

pub struct GcService {
    pool: SqlitePool,
    config: Arc<AppConfig>,
    status: RwLock<GcStatus>,
    cached_size: RwLock<Option<(Instant, u64)>>,
}

impl GcService {
    pub fn new(pool: SqlitePool, config: Arc<AppConfig>) -> Self {
        Self {
            pool,
            config,
            status: RwLock::new(GcStatus::default()),
            cached_size: RwLock::new(None),
        }
    }

    pub async fn status(&self) -> GcStatus {
        self.status.read().await.clone()
    }

    pub async fn bun_cache_size(&self) -> u64 {
        {
            let guard = self.cached_size.read().await;
            if let Some((ts, size)) = *guard {
                if ts.elapsed() < CACHE_SIZE_TTL {
                    return size;
                }
            }
        }
        self.refresh_bun_cache_size().await
    }

    async fn refresh_bun_cache_size(&self) -> u64 {
        let bun_dir = self.config.effective_bun_cache_dir();
        let size = tokio::task::spawn_blocking(move || dir_size(&bun_dir))
            .await
            .unwrap_or(0);
        let mut guard = self.cached_size.write().await;
        *guard = Some((Instant::now(), size));
        size
    }

    pub async fn trigger(self: &Arc<Self>) -> AppResult<GcStatus> {
        {
            let mut st = self.status.write().await;
            if st.running {
                return Err(AppError::Conflict("依赖缓存清理正在进行中".to_string()));
            }
            st.running = true;
            st.phase = "cleaning".to_string();
            st.total_scripts = 0;
            st.precached_scripts = 0;
            st.failed_scripts = 0;
            st.last_error = None;
            st.freed_bytes = 0;
        }

        let svc = Arc::clone(self);
        tokio::spawn(async move {
            svc.run_gc().await;
        });

        Ok(self.status().await)
    }

    async fn run_gc(&self) {
        let before_total = self.refresh_bun_cache_size().await as i64;
        let mut errors = Vec::new();

        // 1. Clean Bun package cache (`bun pm cache rm`) with unified config.sh & cache env
        let base_env = TaskRunner::build_bun_base_env(&self.pool, &self.config).await;
        let mut bun_cmd = Command::new(resolve_bun_bin());
        bun_cmd.args(["pm", "cache", "rm"]).envs(&base_env);
        match bun_cmd.output().await {
            Ok(out) if !out.status.success() => {
                let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
                errors.push(format!("bun pm cache rm: {stderr}"));
            }
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                errors.push(format!("bun pm cache rm error: {e}"));
            }
            _ => {}
        }

        // 2. Re-precache all enabled Bun tasks
        let tasks: Vec<Task> = sqlx::query_as("SELECT * FROM tasks WHERE enabled = 1")
            .fetch_all(&self.pool)
            .await
            .unwrap_or_default();

        {
            let mut st = self.status.write().await;
            st.phase = "precaching".to_string();
            st.total_scripts = tasks.len();
        }

        for task in tasks {
            let res = TaskRunner::precache_task(
                self.pool.clone(),
                Arc::clone(&self.config),
                task.id,
                task.script_path,
                task.runtime,
            )
            .await;

            let mut st = self.status.write().await;
            st.precached_scripts += 1;
            if let Err(e) = res {
                st.failed_scripts += 1;
                errors.push(e.to_string());
            }
        }

        let after_total = self.refresh_bun_cache_size().await as i64;
        let now = Utc::now().to_rfc3339();

        let _ = sqlx::query(
            "INSERT INTO settings (key, value, updated_at) VALUES ('last_gc_at', ?, ?)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
        )
        .bind(&now)
        .bind(&now)
        .execute(&self.pool)
        .await;

        let mut st = self.status.write().await;
        st.running = false;
        st.phase = "done".to_string();
        st.last_run_at = Some(now);
        st.freed_bytes = (before_total - after_total).max(0);
        st.last_error = if errors.is_empty() {
            None
        } else {
            Some(errors.join("; "))
        };
    }
}

pub fn dir_size(path: &Path) -> u64 {
    if !path.exists() {
        return 0;
    }
    let mut total = 0u64;
    let mut stack = vec![path.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if meta.is_dir() {
                stack.push(entry.path());
            } else if meta.is_file() {
                total = total.saturating_add(meta.len());
            }
        }
    }
    total
}

/// Reads current process RSS memory in bytes on Linux from `/proc/self/statm`.
pub fn current_rss_bytes() -> u64 {
    let Ok(statm) = std::fs::read_to_string("/proc/self/statm") else {
        return 0;
    };
    let resident_pages = statm
        .split_whitespace()
        .nth(1)
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(0);
    let page_size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) }.max(4096) as u64;
    resident_pages.saturating_mul(page_size)
}
