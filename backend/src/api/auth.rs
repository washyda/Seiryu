use axum::{
    Extension, Json,
    extract::State,
    http::HeaderMap,
};
use chrono::Utc;
use serde::{Deserialize, Serialize};

use crate::AppState;
use crate::core::auth::{AuthService, Claims};
use crate::core::totp;
use crate::error::{AppError, AppResult};
use crate::models::User;

#[derive(Serialize)]
pub struct AuthStatusResponse {
    pub initialized: bool,
}

#[derive(Deserialize)]
pub struct SetupRequest {
    pub username: String,
    pub password: String,
}

#[derive(Deserialize)]
pub struct LoginRequest {
    pub username: String,
    pub password: String,
    #[serde(default)]
    pub totp_code: Option<String>,
}

#[derive(Deserialize)]
pub struct ChangeUsernameRequest {
    pub new_username: String,
    pub password: String,
}

#[derive(Deserialize)]
pub struct TwoFaVerifyRequest {
    pub code: String,
}

#[derive(Deserialize)]
pub struct TwoFaDisableRequest {
    pub password: String,
}

#[derive(Deserialize)]
pub struct ChangePasswordRequest {
    pub current_password: String,
    pub new_password: String,
}

#[derive(Serialize)]
pub struct AuthResponse {
    pub token: String,
    pub user: UserPublic,
}

#[derive(Serialize)]
pub struct UserPublic {
    pub id: String,
    pub username: String,
}

pub async fn status(State(state): State<AppState>) -> AppResult<Json<AuthStatusResponse>> {
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users")
        .fetch_one(&state.pool)
        .await?;
    Ok(Json(AuthStatusResponse {
        initialized: count > 0,
    }))
}

pub async fn setup(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<SetupRequest>,
) -> AppResult<Json<AuthResponse>> {
    let username = req.username.trim();
    if username.len() < 2 || username.len() > 64 {
        return Err(AppError::BadRequest(
            "Username must be between 2 and 64 characters".to_string(),
        ));
    }

    let password_hash = AuthService::hash_password(&req.password)?;
    let id = uuid::Uuid::now_v7().to_string();
    let now = Utc::now().to_rfc3339();

    let mut tx = state.pool.begin_with("BEGIN IMMEDIATE").await?;
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users")
        .fetch_one(&mut *tx)
        .await?;
    if count > 0 {
        return Err(AppError::Conflict(
            "Admin user is already initialized".to_string(),
        ));
    }

    sqlx::query(
        "INSERT INTO users (id, username, password_hash, created_at, updated_at) VALUES (?, ?, ?, ?, ?)",
    )
    .bind(&id)
    .bind(username)
    .bind(&password_hash)
    .bind(&now)
    .bind(&now)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;

    record_login_log(&state, username, &headers, "success").await;
    let token = state.auth.issue_token(&id, username)?;
    Ok(Json(AuthResponse {
        token,
        user: UserPublic {
            id,
            username: username.to_string(),
        },
    }))
}

pub async fn login(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<LoginRequest>,
) -> AppResult<Json<AuthResponse>> {
    let ip_key = format!("ip:{}", extract_client_ip(&headers));
    let client_key = extract_client_key(&headers, &req.username);
    if let Err(e) = state
        .auth
        .check_rate_limit(&ip_key)
        .and_then(|_| state.auth.check_rate_limit(&client_key))
    {
        record_login_log(&state, req.username.trim(), &headers, "rate_limited").await;
        return Err(e);
    }

    let user: Option<User> = sqlx::query_as("SELECT * FROM users WHERE username = ?")
        .bind(req.username.trim())
        .fetch_optional(&state.pool)
        .await?;

    let Some(user) = user else {
        state.auth.record_login_failure(&client_key);
        state.auth.record_login_failure_with_limit(&ip_key, 20);
        record_login_log(&state, req.username.trim(), &headers, "failed").await;
        return Err(AppError::Unauthorized("用户名或密码错误".to_string()));
    };

    if !AuthService::verify_password(&req.password, &user.password_hash) {
        state.auth.record_login_failure(&client_key);
        state.auth.record_login_failure_with_limit(&ip_key, 20);
        record_login_log(&state, &user.username, &headers, "failed").await;
        return Err(AppError::Unauthorized(
            "用户名或密码错误".to_string(),
        ));
    }

    // Check 2FA (TOTP) if enabled
    if let Some(secret) = get_enabled_totp_secret(&state).await? {
        let now_unix = Utc::now().timestamp().max(0) as u64;
        match req.totp_code.as_deref() {
            None | Some("") => {
                return Err(AppError::Unauthorized("TOTP_REQUIRED".to_string()));
            }
            Some(code) if !totp::verify_totp_code(&secret, code, now_unix) => {
                state.auth.record_login_failure(&client_key);
                state.auth.record_login_failure_with_limit(&ip_key, 20);
                record_login_log(&state, &user.username, &headers, "failed").await;
                return Err(AppError::Unauthorized("两步验证码错误或已过期".to_string()));
            }
            _ => {}
        }
    }

    state.auth.reset_login_failures(&client_key);
    state.auth.reset_login_failures(&ip_key);
    record_login_log(&state, &user.username, &headers, "success").await;
    let token = state.auth.issue_token(&user.id, &user.username)?;

    Ok(Json(AuthResponse {
        token,
        user: UserPublic {
            id: user.id,
            username: user.username,
        },
    }))
}

pub async fn me(Extension(claims): Extension<Claims>) -> Json<UserPublic> {
    Json(UserPublic {
        id: claims.sub,
        username: claims.username,
    })
}

pub async fn change_password(
    State(state): State<AppState>,
    Extension(claims): Extension<Claims>,
    Json(req): Json<ChangePasswordRequest>,
) -> AppResult<Json<serde_json::Value>> {
    let user: User = sqlx::query_as("SELECT * FROM users WHERE id = ?")
        .bind(&claims.sub)
        .fetch_optional(&state.pool)
        .await?
        .ok_or_else(|| AppError::NotFound("User not found".to_string()))?;

    if !AuthService::verify_password(&req.current_password, &user.password_hash) {
        return Err(AppError::BadRequest("当前密码不正确".to_string()));
    }

    let new_hash = AuthService::hash_password(&req.new_password)?;
    let now = Utc::now().to_rfc3339();

    sqlx::query("UPDATE users SET password_hash = ?, updated_at = ? WHERE id = ?")
        .bind(&new_hash)
        .bind(&now)
        .bind(&user.id)
        .execute(&state.pool)
        .await?;

    // Immediately invalidate all previously issued JWTs, then return a fresh token for this session
    state.auth.bump_token_version(&state.pool).await?;
    let new_token = state.auth.issue_token(&user.id, &user.username)?;

    Ok(Json(serde_json::json!({ "ok": true, "token": new_token })))
}

pub async fn issue_ws_ticket(
    State(state): State<AppState>,
    Extension(claims): Extension<Claims>,
) -> Json<serde_json::Value> {
    let ticket = state.auth.issue_ws_ticket(claims);
    Json(serde_json::json!({ "ticket": ticket, "expires_in": 30 }))
}

pub async fn change_username(
    State(state): State<AppState>,
    Extension(claims): Extension<Claims>,
    Json(req): Json<ChangeUsernameRequest>,
) -> AppResult<Json<AuthResponse>> {
    let new_username = req.new_username.trim();
    if new_username.len() < 2 || new_username.len() > 64 {
        return Err(AppError::BadRequest("用户名长度须为 2~64 位".to_string()));
    }
    let user: User = sqlx::query_as("SELECT * FROM users WHERE id = ?")
        .bind(&claims.sub)
        .fetch_optional(&state.pool)
        .await?
        .ok_or_else(|| AppError::NotFound("User not found".to_string()))?;

    if !AuthService::verify_password(&req.password, &user.password_hash) {
        return Err(AppError::BadRequest("当前密码不正确".to_string()));
    }

    let now = Utc::now().to_rfc3339();
    sqlx::query("UPDATE users SET username = ?, updated_at = ? WHERE id = ?")
        .bind(new_username)
        .bind(&now)
        .bind(&user.id)
        .execute(&state.pool)
        .await?;

    state.auth.bump_token_version(&state.pool).await?;
    let token = state.auth.issue_token(&user.id, new_username)?;
    Ok(Json(AuthResponse {
        token,
        user: UserPublic {
            id: user.id,
            username: new_username.to_string(),
        },
    }))
}

pub async fn twofa_status(State(state): State<AppState>) -> AppResult<Json<serde_json::Value>> {
    let enabled = get_enabled_totp_secret(&state).await?.is_some();
    Ok(Json(serde_json::json!({ "enabled": enabled })))
}

pub async fn twofa_setup(
    State(state): State<AppState>,
    Extension(claims): Extension<Claims>,
) -> AppResult<Json<serde_json::Value>> {
    let secret = totp::generate_totp_secret();
    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO settings (key, value, updated_at) VALUES ('totp_pending_secret', ?, ?)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
    )
    .bind(&secret)
    .bind(&now)
    .execute(&state.pool)
    .await?;

    let uri = totp::build_otpauth_uri(&claims.username, &secret);
    Ok(Json(serde_json::json!({
        "secret": secret,
        "otpauth_uri": uri,
    })))
}

pub async fn twofa_enable(
    State(state): State<AppState>,
    Json(req): Json<TwoFaVerifyRequest>,
) -> AppResult<Json<serde_json::Value>> {
    let secret: String = sqlx::query_scalar::<_, String>(
        "SELECT value FROM settings WHERE key = 'totp_pending_secret'",
    )
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::BadRequest("请先生成两步验证密钥".to_string()))?;

    let now_unix = Utc::now().timestamp().max(0) as u64;
    if !totp::verify_totp_code(&secret, &req.code, now_unix) {
        return Err(AppError::BadRequest("6 位验证码校验失败，请重试".to_string()));
    }

    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO settings (key, value, updated_at) VALUES ('totp_secret', ?, ?)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
    )
    .bind(&secret)
    .bind(&now)
    .execute(&state.pool)
    .await?;
    let _ = sqlx::query("DELETE FROM settings WHERE key = 'totp_pending_secret'")
        .execute(&state.pool)
        .await;

    Ok(Json(serde_json::json!({ "enabled": true })))
}

pub async fn twofa_disable(
    State(state): State<AppState>,
    Extension(claims): Extension<Claims>,
    Json(req): Json<TwoFaDisableRequest>,
) -> AppResult<Json<serde_json::Value>> {
    let user: User = sqlx::query_as("SELECT * FROM users WHERE id = ?")
        .bind(&claims.sub)
        .fetch_optional(&state.pool)
        .await?
        .ok_or_else(|| AppError::NotFound("User not found".to_string()))?;

    if !AuthService::verify_password(&req.password, &user.password_hash) {
        return Err(AppError::BadRequest("当前密码不正确".to_string()));
    }

    sqlx::query("DELETE FROM settings WHERE key IN ('totp_secret', 'totp_pending_secret')")
        .execute(&state.pool)
        .await?;

    Ok(Json(serde_json::json!({ "enabled": false })))
}

async fn get_enabled_totp_secret(state: &AppState) -> AppResult<Option<String>> {
    let val: Option<String> =
        sqlx::query_scalar("SELECT value FROM settings WHERE key = 'totp_secret'")
            .fetch_optional(&state.pool)
            .await?;
    Ok(val.filter(|s| !s.trim().is_empty()))
}

fn extract_client_ip(headers: &HeaderMap) -> String {
    headers
        .get("x-forwarded-for")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.split(',').next())
        .or_else(|| headers.get("x-real-ip").and_then(|v| v.to_str().ok()))
        .unwrap_or("127.0.0.1")
        .trim()
        .to_string()
}

fn extract_client_key(headers: &HeaderMap, username: &str) -> String {
    format!("{}:{}", extract_client_ip(headers), username.trim())
}

async fn record_login_log(state: &AppState, username: &str, headers: &HeaderMap, status: &str) {
    let ip = extract_client_ip(headers);
    let ua = headers
        .get("user-agent")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .chars()
        .take(256)
        .collect::<String>();
    let id = uuid::Uuid::now_v7().to_string();
    let now = Utc::now().to_rfc3339();
    let _ = sqlx::query(
        "INSERT INTO login_logs (id, username, ip, user_agent, status, created_at) VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(&id)
    .bind(username)
    .bind(&ip)
    .bind(&ua)
    .bind(status)
    .bind(&now)
    .execute(&state.pool)
    .await;
}
