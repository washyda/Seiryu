use axum::{
    Json,
    extract::{Path, State},
};
use chrono::Utc;
use serde::{Deserialize, Serialize};

use crate::AppState;
use crate::error::{AppError, AppResult};
use crate::models::{EnvMergeRule, EnvVar};

#[derive(Serialize)]
pub struct EnvListResponse {
    pub items: Vec<EnvVar>,
    pub merge_rules: Vec<EnvMergeRule>,
    pub default_delimiter: String,
}

#[derive(Deserialize)]
pub struct CreateEnvRequest {
    pub key: String,
    pub value: String,
    #[serde(default)]
    pub remark: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub sort_order: i64,
}

fn default_true() -> bool {
    true
}

#[derive(Deserialize)]
pub struct UpdateEnvRequest {
    pub key: Option<String>,
    pub value: Option<String>,
    pub remark: Option<String>,
    pub enabled: Option<bool>,
    pub sort_order: Option<i64>,
}

#[derive(Deserialize)]
pub struct SetDelimiterRequest {
    pub delimiter: String,
}

#[derive(Deserialize)]
pub struct BatchEnvRequest {
    pub ids: Vec<String>,
    /// "enable" | "disable" | "delete"
    pub action: String,
}

pub async fn list_envs(State(state): State<AppState>) -> AppResult<Json<EnvListResponse>> {
    let items: Vec<EnvVar> = sqlx::query_as(
        "SELECT * FROM env_vars ORDER BY key ASC, sort_order ASC, created_at ASC",
    )
    .fetch_all(&state.pool)
    .await?;

    let merge_rules: Vec<EnvMergeRule> =
        sqlx::query_as("SELECT * FROM env_merge_rules ORDER BY key ASC")
            .fetch_all(&state.pool)
            .await?;

    let default_delimiter = sqlx::query_scalar::<_, String>(
        "SELECT value FROM settings WHERE key = 'default_env_delimiter'",
    )
    .fetch_optional(&state.pool)
    .await?
    .unwrap_or_else(|| "&".to_string());

    Ok(Json(EnvListResponse {
        items,
        merge_rules,
        default_delimiter,
    }))
}

pub async fn create_env(
    State(state): State<AppState>,
    Json(req): Json<CreateEnvRequest>,
) -> AppResult<Json<EnvVar>> {
    let key = req.key.trim();
    if key.is_empty() || key.contains('=') || key.contains('\0') {
        return Err(AppError::BadRequest("Invalid environment variable key".to_string()));
    }

    let id = uuid::Uuid::now_v7().to_string();
    let now = Utc::now().to_rfc3339();
    let enabled = if req.enabled { 1 } else { 0 };

    sqlx::query(
        "INSERT INTO env_vars (id, key, value, remark, enabled, sort_order, created_at, updated_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&id)
    .bind(key)
    .bind(&req.value)
    .bind(&req.remark)
    .bind(enabled)
    .bind(req.sort_order)
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await?;

    let item: EnvVar = sqlx::query_as("SELECT * FROM env_vars WHERE id = ?")
        .bind(&id)
        .fetch_one(&state.pool)
        .await?;

    Ok(Json(item))
}

pub async fn update_env(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<UpdateEnvRequest>,
) -> AppResult<Json<EnvVar>> {
    let existing: EnvVar = sqlx::query_as("SELECT * FROM env_vars WHERE id = ?")
        .bind(&id)
        .fetch_optional(&state.pool)
        .await?
        .ok_or_else(|| AppError::NotFound(format!("Env var not found: {id}")))?;

    let key = match req.key {
        Some(k) => {
            let trimmed = k.trim();
            if trimmed.is_empty() || trimmed.contains('=') || trimmed.contains('\0') {
                return Err(AppError::BadRequest("Invalid environment variable key".to_string()));
            }
            trimmed.to_string()
        }
        None => existing.key,
    };
    let value = req.value.unwrap_or(existing.value);
    let remark = req.remark.unwrap_or(existing.remark);
    let enabled = req
        .enabled
        .map(|b| if b { 1 } else { 0 })
        .unwrap_or(existing.enabled);
    let sort_order = req.sort_order.unwrap_or(existing.sort_order);
    let now = Utc::now().to_rfc3339();

    sqlx::query(
        "UPDATE env_vars SET key = ?, value = ?, remark = ?, enabled = ?, sort_order = ?, updated_at = ? WHERE id = ?",
    )
    .bind(&key)
    .bind(&value)
    .bind(&remark)
    .bind(enabled)
    .bind(sort_order)
    .bind(&now)
    .bind(&id)
    .execute(&state.pool)
    .await?;

    let updated: EnvVar = sqlx::query_as("SELECT * FROM env_vars WHERE id = ?")
        .bind(&id)
        .fetch_one(&state.pool)
        .await?;

    Ok(Json(updated))
}

pub async fn delete_env(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> AppResult<Json<serde_json::Value>> {
    let res = sqlx::query("DELETE FROM env_vars WHERE id = ?")
        .bind(&id)
        .execute(&state.pool)
        .await?;

    if res.rows_affected() == 0 {
        return Err(AppError::NotFound(format!("Env var not found: {id}")));
    }

    Ok(Json(serde_json::json!({ "deleted": id })))
}

pub async fn set_delimiter(
    State(state): State<AppState>,
    Path(key): Path<String>,
    Json(req): Json<SetDelimiterRequest>,
) -> AppResult<Json<EnvMergeRule>> {
    let key = key.trim();
    if key.is_empty() {
        return Err(AppError::BadRequest("Key cannot be empty".to_string()));
    }

    sqlx::query(
        "INSERT INTO env_merge_rules (key, delimiter) VALUES (?, ?)
         ON CONFLICT(key) DO UPDATE SET delimiter = excluded.delimiter",
    )
    .bind(key)
    .bind(&req.delimiter)
    .execute(&state.pool)
    .await?;

    Ok(Json(EnvMergeRule {
        key: key.to_string(),
        delimiter: req.delimiter,
    }))
}

pub async fn batch_envs(
    State(state): State<AppState>,
    Json(req): Json<BatchEnvRequest>,
) -> AppResult<Json<serde_json::Value>> {
    let now = Utc::now().to_rfc3339();
    let mut affected = 0usize;
    for id in &req.ids {
        let r = match req.action.as_str() {
            "enable" => {
                sqlx::query("UPDATE env_vars SET enabled = 1, updated_at = ? WHERE id = ?")
                    .bind(&now)
                    .bind(id)
                    .execute(&state.pool)
                    .await?
            }
            "disable" => {
                sqlx::query("UPDATE env_vars SET enabled = 0, updated_at = ? WHERE id = ?")
                    .bind(&now)
                    .bind(id)
                    .execute(&state.pool)
                    .await?
            }
            "delete" => {
                sqlx::query("DELETE FROM env_vars WHERE id = ?")
                    .bind(id)
                    .execute(&state.pool)
                    .await?
            }
            other => {
                return Err(AppError::BadRequest(format!(
                    "Unsupported batch env action: {other}"
                )));
            }
        };
        affected += r.rows_affected() as usize;
    }
    Ok(Json(serde_json::json!({ "action": req.action, "affected": affected })))
}
