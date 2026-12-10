use std::sync::OnceLock;
use std::time::{Duration, Instant};

use axum::{
    Json,
    extract::{Path, State},
};
use chrono::Utc;
use dashmap::DashMap;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::AppState;
use crate::core::auth::AuthService;
use crate::core::totp::hmac_sha1;
use crate::error::{AppError, AppResult};
use crate::models::ApiApp;

const APP_CACHE_TTL: Duration = Duration::from_secs(300);
const LAST_USED_TOUCH_INTERVAL: Duration = Duration::from_secs(60);

struct CachedApp {
    secret_mac: [u8; 20],
    app: ApiApp,
    expires_at: Instant,
    last_db_touch: Instant,
}

fn app_cache() -> &'static DashMap<String, CachedApp> {
    static CACHE: OnceLock<DashMap<String, CachedApp>> = OnceLock::new();
    CACHE.get_or_init(DashMap::new)
}

fn cache_hmac_key() -> &'static [u8; 32] {
    static KEY: OnceLock<[u8; 32]> = OnceLock::new();
    KEY.get_or_init(|| {
        let mut buf = [0u8; 32];
        buf[..16].copy_from_slice(uuid::Uuid::new_v4().as_bytes());
        buf[16..].copy_from_slice(uuid::Uuid::new_v4().as_bytes());
        buf
    })
}

fn ct_eq(a: &[u8; 20], b: &[u8; 20]) -> bool {
    let mut diff = 0u8;
    for i in 0..20 {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

fn invalidate_app_cache(client_id: &str) {
    app_cache().remove(client_id);
}

#[derive(Deserialize)]
pub struct CreateAppRequest {
    pub name: String,
    #[serde(default = "default_scopes")]
    pub scopes: String,
}

fn default_scopes() -> String {
    "all".to_string()
}

#[derive(Deserialize)]
pub struct UpdateAppRequest {
    pub name: Option<String>,
    pub scopes: Option<String>,
    pub enabled: Option<bool>,
}

#[derive(Serialize)]
pub struct CreatedAppResponse {
    pub app: ApiApp,
    /// Full Bearer API key shown ONLY once on creation/reset: `sr_<client_id>.<secret>`
    pub api_token: String,
}

pub async fn list_apps(State(state): State<AppState>) -> AppResult<Json<Vec<ApiApp>>> {
    let apps: Vec<ApiApp> = sqlx::query_as("SELECT * FROM api_apps ORDER BY created_at DESC")
        .fetch_all(&state.pool)
        .await?;
    Ok(Json(apps))
}

pub async fn create_app(
    State(state): State<AppState>,
    Json(req): Json<CreateAppRequest>,
) -> AppResult<Json<CreatedAppResponse>> {
    let name = req.name.trim();
    if name.is_empty() {
        return Err(AppError::BadRequest("应用名称不能为空".to_string()));
    }

    let id = uuid::Uuid::now_v7().to_string();
    let client_id = uuid::Uuid::new_v4().simple().to_string()[..12].to_string();
    let secret = format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        &uuid::Uuid::new_v4().simple().to_string()[..8]
    );
    let secret_hash = AuthService::hash_password(&secret)?;
    let api_token = format!("sr_{client_id}.{secret}");
    let token_prefix = format!("sr_{client_id}.****");
    let now = Utc::now().to_rfc3339();

    sqlx::query(
        "INSERT INTO api_apps (id, name, client_id, secret_hash, token_prefix, scopes, enabled, created_at, updated_at)
         VALUES (?, ?, ?, ?, ?, ?, 1, ?, ?)",
    )
    .bind(&id)
    .bind(name)
    .bind(&client_id)
    .bind(&secret_hash)
    .bind(&token_prefix)
    .bind(&req.scopes)
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await?;

    let app: ApiApp = sqlx::query_as("SELECT * FROM api_apps WHERE id = ?")
        .bind(&id)
        .fetch_one(&state.pool)
        .await?;

    Ok(Json(CreatedAppResponse { app, api_token }))
}

pub async fn update_app(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<UpdateAppRequest>,
) -> AppResult<Json<ApiApp>> {
    let existing: ApiApp = sqlx::query_as("SELECT * FROM api_apps WHERE id = ?")
        .bind(&id)
        .fetch_optional(&state.pool)
        .await?
        .ok_or_else(|| AppError::NotFound(format!("App not found: {id}")))?;

    let name = req.name.unwrap_or(existing.name);
    let scopes = req.scopes.unwrap_or(existing.scopes);
    let enabled = req
        .enabled
        .map(|b| if b { 1 } else { 0 })
        .unwrap_or(existing.enabled);
    let now = Utc::now().to_rfc3339();

    sqlx::query("UPDATE api_apps SET name = ?, scopes = ?, enabled = ?, updated_at = ? WHERE id = ?")
        .bind(&name)
        .bind(&scopes)
        .bind(enabled)
        .bind(&now)
        .bind(&id)
        .execute(&state.pool)
        .await?;

    invalidate_app_cache(&existing.client_id);

    let updated: ApiApp = sqlx::query_as("SELECT * FROM api_apps WHERE id = ?")
        .bind(&id)
        .fetch_one(&state.pool)
        .await?;

    Ok(Json(updated))
}

pub async fn reset_app_secret(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> AppResult<Json<CreatedAppResponse>> {
    let existing: ApiApp = sqlx::query_as("SELECT * FROM api_apps WHERE id = ?")
        .bind(&id)
        .fetch_optional(&state.pool)
        .await?
        .ok_or_else(|| AppError::NotFound(format!("App not found: {id}")))?;

    let secret = format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        &uuid::Uuid::new_v4().simple().to_string()[..8]
    );
    let secret_hash = AuthService::hash_password(&secret)?;
    let api_token = format!("sr_{}.{secret}", existing.client_id);
    let now = Utc::now().to_rfc3339();

    sqlx::query("UPDATE api_apps SET secret_hash = ?, updated_at = ? WHERE id = ?")
        .bind(&secret_hash)
        .bind(&now)
        .bind(&id)
        .execute(&state.pool)
        .await?;

    invalidate_app_cache(&existing.client_id);

    let app: ApiApp = sqlx::query_as("SELECT * FROM api_apps WHERE id = ?")
        .bind(&id)
        .fetch_one(&state.pool)
        .await?;

    Ok(Json(CreatedAppResponse { app, api_token }))
}

pub async fn delete_app(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> AppResult<Json<Value>> {
    let res = sqlx::query("DELETE FROM api_apps WHERE id = ?")
        .bind(&id)
        .execute(&state.pool)
        .await?;
    if res.rows_affected() == 0 {
        return Err(AppError::NotFound(format!("App not found: {id}")));
    }
    app_cache().retain(|_, v| v.app.id != id);
    Ok(Json(json!({ "deleted": id })))
}

/// Validates an OpenAPI `sr_<client_id>.<secret>` token with short-lived in-memory HMAC cache
/// (avoiding repeated Argon2id CPU/RAM overhead) and throttled `last_used_at` updates.
pub async fn verify_api_app_token(state: &AppState, token: &str) -> Option<ApiApp> {
    let body = token.strip_prefix("sr_")?;
    let (client_id, secret) = body.split_once('.')?;
    let mac = hmac_sha1(cache_hmac_key(), secret.as_bytes());
    let now_inst = Instant::now();

    if let Some(mut entry) = app_cache().get_mut(client_id) {
        if now_inst < entry.expires_at && ct_eq(&entry.secret_mac, &mac) {
            let app = entry.app.clone();
            if entry.last_db_touch.elapsed() >= LAST_USED_TOUCH_INTERVAL {
                entry.last_db_touch = now_inst;
                let pool = state.pool.clone();
                let app_id = app.id.clone();
                tokio::spawn(async move {
                    let now = Utc::now().to_rfc3339();
                    let _ = sqlx::query("UPDATE api_apps SET last_used_at = ? WHERE id = ?")
                        .bind(&now)
                        .bind(&app_id)
                        .execute(&pool)
                        .await;
                });
            }
            return Some(app);
        }
    }

    let app: ApiApp = sqlx::query_as("SELECT * FROM api_apps WHERE client_id = ? AND enabled = 1")
        .bind(client_id)
        .fetch_optional(&state.pool)
        .await
        .ok()??;

    if !AuthService::verify_password(secret, &app.secret_hash) {
        return None;
    }

    app_cache().insert(
        client_id.to_string(),
        CachedApp {
            secret_mac: mac,
            app: app.clone(),
            expires_at: now_inst + APP_CACHE_TTL,
            last_db_touch: now_inst,
        },
    );

    let now = Utc::now().to_rfc3339();
    let _ = sqlx::query("UPDATE api_apps SET last_used_at = ? WHERE id = ?")
        .bind(&now)
        .bind(&app.id)
        .execute(&state.pool)
        .await;

    Some(app)
}
