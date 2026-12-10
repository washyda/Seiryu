use std::path::Path;
use std::str::FromStr;
use std::time::Duration;

use sqlx::SqlitePool;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};

use crate::error::{AppError, AppResult};

pub async fn init_db(db_path: &Path) -> AppResult<SqlitePool> {
    if let Some(parent) = db_path.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }

    let db_url = format!("sqlite://{}", db_path.to_string_lossy());
    let options = SqliteConnectOptions::from_str(&db_url)
        .map_err(|e| AppError::Internal(format!("Invalid SQLite URL: {e}")))?
        .create_if_missing(true)
        .journal_mode(SqliteJournalMode::Wal)
        .synchronous(SqliteSynchronous::Normal)
        .foreign_keys(true)
        .busy_timeout(Duration::from_secs(5));

    let pool = SqlitePoolOptions::new()
        .max_connections(8)
        .connect_with(options)
        .await?;

    sqlx::migrate!("./migrations")
        .run(&pool)
        .await
        .map_err(|e| AppError::Internal(format!("Migration failed: {e}")))?;

    Ok(pool)
}

pub(crate) async fn recover_interrupted(pool: &SqlitePool) -> AppResult<()> {
    #[cfg(target_os = "linux")]
    crate::core::process_recovery::stop_interrupted(pool).await?;

    // Mark any leftover 'running'/'syncing' states from an abrupt crash cleanly
    let now = chrono::Utc::now().to_rfc3339();
    sqlx::query(
        "UPDATE task_runs SET status = 'killed', finished_at = ? WHERE status = 'running'",
    )
    .bind(&now)
    .execute(pool)
    .await?;

    sqlx::query(
        "UPDATE tasks SET last_status = 'killed', updated_at = ? WHERE last_status = 'running'",
    )
    .bind(&now)
    .execute(pool)
    .await?;

    sqlx::query(
        "UPDATE tasks SET precache_status = 'idle', updated_at = ? WHERE precache_status = 'running'",
    )
    .bind(&now)
    .execute(pool)
    .await?;

    sqlx::query(
        "UPDATE subscriptions SET status = 'failed', last_log = '服务重启中断了上次同步', updated_at = ? WHERE status = 'syncing'",
    )
    .bind(&now)
    .execute(pool)
    .await?;

    Ok(())
}
