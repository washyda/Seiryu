pub mod api;
pub mod config;
pub mod core;
pub mod db;
pub mod embed;
pub mod error;
pub mod models;

use std::sync::Arc;

use axum::Router;
use dashmap::DashMap;
use sqlx::SqlitePool;
use tokio_util::sync::CancellationToken;

use crate::config::AppConfig;
use crate::core::auth::AuthService;
use crate::core::gc::GcService;
use crate::core::log_hub::LogHub;
use crate::core::runner::TaskRunner;
use crate::core::scheduler::CronScheduler;
use crate::error::AppResult;

#[derive(Clone)]
pub struct AppState {
    _instance_lock: Arc<std::fs::File>,
    pub pool: SqlitePool,
    pub config: Arc<AppConfig>,
    pub auth: Arc<AuthService>,
    pub log_hub: Arc<LogHub>,
    pub runner: Arc<TaskRunner>,
    pub scheduler: Arc<CronScheduler>,
    pub active_subs: Arc<DashMap<String, ()>>,
    pub gc: Arc<GcService>,
    pub shutdown: CancellationToken,
}

impl AppState {
    pub async fn bootstrap(mut config: AppConfig) -> AppResult<Self> {
        // Child processes change working directory. Resolve paths against the startup directory once.
        config.data_dir = std::path::absolute(&config.data_dir)?;
        config.bun_cache_dir = Some(std::path::absolute(config.effective_bun_cache_dir())?);
        tokio::fs::create_dir_all(&config.data_dir).await?;
        tokio::fs::create_dir_all(config.scripts_dir()).await?;
        tokio::fs::create_dir_all(config.logs_dir()).await?;

        // Startup recovery is exclusive to the owner of this data directory.
        let lock = std::fs::OpenOptions::new().create(true).truncate(false).write(true)
            .open(config.data_dir.join(".seiryu.lock"))?;
        lock.try_lock().map_err(|e| match e {
            std::fs::TryLockError::WouldBlock => crate::error::AppError::Conflict(
                "数据目录已被另一个 Seiryu 实例使用".into()),
            std::fs::TryLockError::Error(error) => error.into(),
        })?;
        api::subscriptions::cleanup_abandoned_staging(&config.scripts_dir())?;
        let pool = db::init_db(&config.db_path()).await?;
        db::recover_interrupted(&pool).await?;
        api::subscriptions::recover_publications(&pool, &config.scripts_dir()).await?;
        let auth = Arc::new(AuthService::init(&pool, config.jwt_secret.clone()).await?);
        let config = Arc::new(config);
        let log_hub = Arc::new(LogHub::new());
        let shutdown = CancellationToken::new();

        let runner = Arc::new(TaskRunner::new(
            pool.clone(),
            Arc::clone(&config),
            Arc::clone(&log_hub),
        ));
        let active_subs = Arc::new(DashMap::new());
        let scheduler = Arc::new(CronScheduler::new(
            pool.clone(),
            Arc::clone(&config),
            Arc::clone(&runner),
            Arc::clone(&active_subs),
            shutdown.clone(),
        ));
        let gc = Arc::new(GcService::new(pool.clone(), Arc::clone(&config)));

        Ok(Self {
            _instance_lock: Arc::new(lock),
            pool,
            config,
            auth,
            log_hub,
            runner,
            scheduler,
            active_subs,
            gc,
            shutdown,
        })
    }
}

pub fn build_app(state: AppState) -> Router {
    api::build_router(state)
}
