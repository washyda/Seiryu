use std::collections::HashMap;

use axum::{Json, extract::State};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::AppState;
use crate::core::gc::{GcStatus, current_rss_bytes};
use crate::core::runtime::{RuntimeProbe, probe_runtimes};
use crate::error::AppResult;
use crate::models::{EnvMergeRule, EnvVar, LoginLog, NotificationChannel, Subscription, Task};

#[derive(Serialize)]
pub struct SystemInfoResponse {
    pub version: String,
    pub rss_bytes: u64,
    pub bun_cache_bytes: u64,
    pub bun_cache_dir: String,
    pub runtimes: Vec<RuntimeProbe>,
    pub gc: GcStatus,
}

#[derive(Deserialize)]
pub struct UpdateSettingsRequest {
    pub default_env_delimiter: Option<String>,
    pub log_retention_days: Option<i64>,
    pub default_timeout_secs: Option<i64>,
    pub npm_registry: Option<String>,
    pub theme: Option<String>,
    pub list_density: Option<String>,
}

pub async fn health() -> Json<Value> {
    Json(json!({ "status": "ok", "service": "seiryu" }))
}

pub async fn system_info(State(state): State<AppState>) -> AppResult<Json<SystemInfoResponse>> {
    let runtimes = probe_runtimes().await;
    let bun_cache_bytes = state.gc.bun_cache_size().await;
    let gc = state.gc.status().await;

    Ok(Json(SystemInfoResponse {
        version: env!("CARGO_PKG_VERSION").to_string(),
        rss_bytes: current_rss_bytes(),
        bun_cache_bytes,
        bun_cache_dir: state
            .config
            .effective_bun_cache_dir()
            .to_string_lossy()
            .to_string(),
        runtimes,
        gc,
    }))
}

pub async fn trigger_gc(State(state): State<AppState>) -> AppResult<Json<GcStatus>> {
    let status = state.gc.trigger().await?;
    Ok(Json(status))
}

pub async fn gc_status(State(state): State<AppState>) -> AppResult<Json<GcStatus>> {
    Ok(Json(state.gc.status().await))
}

pub async fn get_settings(State(state): State<AppState>) -> AppResult<Json<HashMap<String, String>>> {
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT key, value FROM settings WHERE key NOT IN ('jwt_secret', 'totp_secret', 'totp_pending_secret', 'totp_last_step', 'auth_token_version')",
    )
    .fetch_all(&state.pool)
    .await?;

    let mut map: HashMap<String, String> = rows.into_iter().collect();
    map.entry("default_env_delimiter".to_string())
        .or_insert_with(|| "&".to_string());
    map.entry("log_retention_days".to_string())
        .or_insert_with(|| "30".to_string());
    map.entry("default_timeout_secs".to_string())
        .or_insert_with(|| "300".to_string());
    map.entry("npm_registry".to_string())
        .or_insert_with(String::new);
    map.entry("theme".to_string())
        .or_insert_with(|| "light".to_string());
    map.entry("list_density".to_string())
        .or_insert_with(|| "comfortable".to_string());

    Ok(Json(map))
}

pub async fn update_settings(
    State(state): State<AppState>,
    Json(req): Json<UpdateSettingsRequest>,
) -> AppResult<Json<HashMap<String, String>>> {
    let now = Utc::now().to_rfc3339();

    if let Some(delim) = req.default_env_delimiter {
        upsert_setting(&state, "default_env_delimiter", &delim, &now).await?;
    }
    if let Some(days) = req.log_retention_days {
        let clamped = days.max(0).to_string();
        upsert_setting(&state, "log_retention_days", &clamped, &now).await?;
    }
    if let Some(timeout) = req.default_timeout_secs {
        let clamped = timeout.max(0).to_string();
        upsert_setting(&state, "default_timeout_secs", &clamped, &now).await?;
    }
    if let Some(reg) = req.npm_registry {
        upsert_setting(&state, "npm_registry", reg.trim(), &now).await?;
    }
    if let Some(theme) = req.theme {
        if matches!(theme.as_str(), "light" | "dark" | "system") {
            upsert_setting(&state, "theme", &theme, &now).await?;
        }
    }
    if let Some(density) = req.list_density {
        if matches!(density.as_str(), "comfortable" | "compact") {
            upsert_setting(&state, "list_density", &density, &now).await?;
        }
    }

    get_settings(State(state)).await
}

pub async fn export_backup(State(state): State<AppState>) -> AppResult<Json<Value>> {
    let tasks: Vec<Task> = sqlx::query_as("SELECT * FROM tasks ORDER BY created_at ASC")
        .fetch_all(&state.pool)
        .await?;
    let envs: Vec<EnvVar> = sqlx::query_as("SELECT * FROM env_vars ORDER BY key ASC, sort_order ASC")
        .fetch_all(&state.pool)
        .await?;
    let env_rules: Vec<EnvMergeRule> = sqlx::query_as("SELECT * FROM env_merge_rules")
        .fetch_all(&state.pool)
        .await?;
    let subscriptions: Vec<Subscription> = sqlx::query_as("SELECT * FROM subscriptions")
        .fetch_all(&state.pool)
        .await?;
    let channels: Vec<NotificationChannel> = sqlx::query_as("SELECT * FROM notification_channels")
        .fetch_all(&state.pool)
        .await?;
    let settings_rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT key, value FROM settings WHERE key NOT IN ('jwt_secret', 'totp_secret', 'totp_pending_secret', 'totp_last_step', 'auth_token_version')",
    )
    .fetch_all(&state.pool)
    .await?;

    Ok(Json(json!({
        "exported_at": Utc::now().to_rfc3339(),
        "version": env!("CARGO_PKG_VERSION"),
        "tasks": tasks,
        "env_vars": envs,
        "env_merge_rules": env_rules,
        "subscriptions": subscriptions,
        "notification_channels": channels,
        "settings": settings_rows.into_iter().collect::<HashMap<String, String>>(),
    })))
}

pub async fn list_login_logs(State(state): State<AppState>) -> AppResult<Json<Vec<LoginLog>>> {
    let logs: Vec<LoginLog> =
        sqlx::query_as("SELECT * FROM login_logs ORDER BY created_at DESC LIMIT 100")
            .fetch_all(&state.pool)
            .await?;
    Ok(Json(logs))
}

pub async fn clear_login_logs(State(state): State<AppState>) -> AppResult<Json<Value>> {
    sqlx::query("DELETE FROM login_logs")
        .execute(&state.pool)
        .await?;
    Ok(Json(json!({ "cleared": true })))
}

pub async fn resolve_default_timeout<'a>(db: impl sqlx::Executor<'a, Database = sqlx::Sqlite>) -> i64 {
    sqlx::query_scalar::<_, String>(
        "SELECT value FROM settings WHERE key = 'default_timeout_secs'",
    )
    .fetch_optional(db)
    .await
    .ok()
    .flatten()
    .and_then(|v| v.parse::<i64>().ok())
    .map(|v| v.max(0))
    .unwrap_or(300)
}

async fn upsert_setting(state: &AppState, key: &str, value: &str, now: &str) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO settings (key, value, updated_at) VALUES (?, ?, ?)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
    )
    .bind(key)
    .bind(value)
    .bind(now)
    .execute(&state.pool)
    .await?;
    Ok(())
}
