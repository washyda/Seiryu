use axum::{
    Json,
    extract::{Path, State},
    http::HeaderMap,
};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::AppState;
use crate::core::notify::{
    dispatch_notifications, mask_channel_config, merge_masked_secret, send_to_channel,
    validate_channel_config,
};
use crate::error::{AppError, AppResult};
use crate::models::NotificationChannel;

#[derive(Serialize)]
pub struct ChannelView {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub enabled: bool,
    pub on_success: bool,
    pub on_failure: bool,
    pub config: Value,
    pub created_at: String,
    pub updated_at: String,
}

impl From<NotificationChannel> for ChannelView {
    fn from(ch: NotificationChannel) -> Self {
        let config = mask_channel_config(&ch.kind, &ch.config_json);
        Self {
            id: ch.id,
            name: ch.name,
            kind: ch.kind,
            enabled: ch.enabled != 0,
            on_success: ch.on_success != 0,
            on_failure: ch.on_failure != 0,
            config,
            created_at: ch.created_at,
            updated_at: ch.updated_at,
        }
    }
}

#[derive(Deserialize)]
pub struct CreateChannelRequest {
    pub name: String,
    pub kind: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub on_success: bool,
    #[serde(default = "default_true")]
    pub on_failure: bool,
    pub config: Value,
}

fn default_true() -> bool {
    true
}

#[derive(Deserialize)]
pub struct UpdateChannelRequest {
    pub name: Option<String>,
    pub enabled: Option<bool>,
    pub on_success: Option<bool>,
    pub on_failure: Option<bool>,
    pub config: Option<Value>,
}

#[derive(Deserialize)]
pub struct TestChannelRequest {
    #[serde(default = "default_test_title")]
    pub title: String,
    #[serde(default = "default_test_content")]
    pub content: String,
}

fn default_test_title() -> String {
    "[Seiryu] Test Notification".to_string()
}

fn default_test_content() -> String {
    "This is a test notification sent from Seiryu scheduler.".to_string()
}

#[derive(Deserialize)]
pub struct EmitNotifyRequest {
    pub title: String,
    pub content: String,
}

pub async fn list_channels(State(state): State<AppState>) -> AppResult<Json<Vec<ChannelView>>> {
    let rows: Vec<NotificationChannel> =
        sqlx::query_as("SELECT * FROM notification_channels ORDER BY created_at ASC")
            .fetch_all(&state.pool)
            .await?;

    Ok(Json(rows.into_iter().map(ChannelView::from).collect()))
}

pub async fn create_channel(
    State(state): State<AppState>,
    Json(req): Json<CreateChannelRequest>,
) -> AppResult<Json<ChannelView>> {
    let name = req.name.trim();
    if name.is_empty() {
        return Err(AppError::BadRequest("Channel name is required".to_string()));
    }
    validate_channel_config(&req.kind, &req.config)?;

    let id = uuid::Uuid::now_v7().to_string();
    let now = Utc::now().to_rfc3339();
    let config_json = serde_json::to_string(&req.config)
        .map_err(|e| AppError::BadRequest(format!("Invalid JSON config: {e}")))?;

    sqlx::query(
        "INSERT INTO notification_channels (id, name, kind, enabled, on_success, on_failure, config_json, created_at, updated_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&id)
    .bind(name)
    .bind(&req.kind)
    .bind(if req.enabled { 1 } else { 0 })
    .bind(if req.on_success { 1 } else { 0 })
    .bind(if req.on_failure { 1 } else { 0 })
    .bind(&config_json)
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await?;

    let created: NotificationChannel =
        sqlx::query_as("SELECT * FROM notification_channels WHERE id = ?")
            .bind(&id)
            .fetch_one(&state.pool)
            .await?;

    Ok(Json(ChannelView::from(created)))
}

pub async fn update_channel(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<UpdateChannelRequest>,
) -> AppResult<Json<ChannelView>> {
    let existing: NotificationChannel =
        sqlx::query_as("SELECT * FROM notification_channels WHERE id = ?")
            .bind(&id)
            .fetch_optional(&state.pool)
            .await?
            .ok_or_else(|| AppError::NotFound(format!("Notification channel not found: {id}")))?;

    let name = req.name.unwrap_or(existing.name);
    let enabled = req
        .enabled
        .map(|b| if b { 1 } else { 0 })
        .unwrap_or(existing.enabled);
    let on_success = req
        .on_success
        .map(|b| if b { 1 } else { 0 })
        .unwrap_or(existing.on_success);
    let on_failure = req
        .on_failure
        .map(|b| if b { 1 } else { 0 })
        .unwrap_or(existing.on_failure);

    let config_json = match req.config {
        Some(mut incoming) => {
            merge_masked_secret(&existing.kind, &existing.config_json, &mut incoming);
            validate_channel_config(&existing.kind, &incoming)?;
            serde_json::to_string(&incoming)
                .map_err(|e| AppError::BadRequest(format!("Invalid config: {e}")))?
        }
        None => existing.config_json,
    };

    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "UPDATE notification_channels SET name = ?, enabled = ?, on_success = ?, on_failure = ?, config_json = ?, updated_at = ? WHERE id = ?",
    )
    .bind(&name)
    .bind(enabled)
    .bind(on_success)
    .bind(on_failure)
    .bind(&config_json)
    .bind(&now)
    .bind(&id)
    .execute(&state.pool)
    .await?;

    let updated: NotificationChannel =
        sqlx::query_as("SELECT * FROM notification_channels WHERE id = ?")
            .bind(&id)
            .fetch_one(&state.pool)
            .await?;

    Ok(Json(ChannelView::from(updated)))
}

pub async fn delete_channel(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> AppResult<Json<Value>> {
    let res = sqlx::query("DELETE FROM notification_channels WHERE id = ?")
        .bind(&id)
        .execute(&state.pool)
        .await?;
    if res.rows_affected() == 0 {
        return Err(AppError::NotFound(format!(
            "Notification channel not found: {id}"
        )));
    }
    Ok(Json(json!({ "deleted": id })))
}

pub async fn test_channel(
    State(state): State<AppState>,
    Path(id): Path<String>,
    body: Option<Json<TestChannelRequest>>,
) -> AppResult<Json<Value>> {
    let ch: NotificationChannel =
        sqlx::query_as("SELECT * FROM notification_channels WHERE id = ?")
            .bind(&id)
            .fetch_optional(&state.pool)
            .await?
            .ok_or_else(|| AppError::NotFound(format!("Notification channel not found: {id}")))?;

    let req = body.map(|b| b.0).unwrap_or(TestChannelRequest {
        title: default_test_title(),
        content: default_test_content(),
    });

    send_to_channel(&ch, &req.title, &req.content).await?;
    Ok(Json(json!({ "sent": true })))
}

/// Endpoint invoked by running scripts via `SEIRYU_NOTIFY_URL` + `SEIRYU_NOTIFY_TOKEN`
/// (or by an authenticated admin JWT).
pub async fn emit_from_script(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<EmitNotifyRequest>,
) -> AppResult<Json<Value>> {
    let header_token = headers
        .get("x-seiryu-notify-token")
        .and_then(|v| v.to_str().ok())
        .or_else(|| {
            headers
                .get("authorization")
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.strip_prefix("Bearer "))
        });

    let authorized = match header_token {
        Some(tok) if tok == state.config.notify_internal_token => true,
        Some(tok) => state.auth.verify_token(tok).is_ok(),
        None => false,
    };

    if !authorized {
        return Err(AppError::Unauthorized(
            "Invalid or missing notification token".to_string(),
        ));
    }

    let outcomes = dispatch_notifications(&state.pool, &req.title, &req.content, None).await;
    let succeeded = outcomes.iter().filter(|(_, r)| r.is_ok()).count();
    let failed: Vec<Value> = outcomes
        .into_iter()
        .filter_map(|(id, r)| r.err().map(|err| json!({ "channel_id": id, "error": err })))
        .collect();

    Ok(Json(json!({
        "dispatched": succeeded + failed.len(),
        "succeeded": succeeded,
        "failed": failed,
    })))
}
