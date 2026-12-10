use std::net::{IpAddr, SocketAddr};

use axum::{
    Extension, Json,
    extract::{ConnectInfo, State},
    http::HeaderMap,
};
use chrono::Utc;
use serde::{Deserialize, Serialize};

use crate::AppState;
use crate::config::{IpNet, canonicalize_ip, is_trusted_proxy};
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
    pub password: String,
}

#[derive(Deserialize)]
pub struct TwoFaPasswordRequest {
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
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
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

    let client_ip = extract_client_ip(&headers, peer.ip(), &state.config.trusted_proxies);
    record_login_log(&state, username, &client_ip, &headers, "success").await;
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
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(req): Json<LoginRequest>,
) -> AppResult<Json<AuthResponse>> {
    let client_ip = extract_client_ip(&headers, peer.ip(), &state.config.trusted_proxies);
    let ip_key = format!("ip:{client_ip}");
    let client_key = format!("{client_ip}:{}", req.username.trim());
    if let Err(e) = state
        .auth
        .check_rate_limit(&ip_key)
        .and_then(|_| state.auth.check_rate_limit(&client_key))
    {
        record_login_log(&state, req.username.trim(), &client_ip, &headers, "rate_limited").await;
        return Err(e);
    }

    let user: Option<User> = sqlx::query_as("SELECT * FROM users WHERE username = ?")
        .bind(req.username.trim())
        .fetch_optional(&state.pool)
        .await?;

    let Some(user) = user else {
        state.auth.record_login_failure(&client_key);
        state.auth.record_login_failure_with_limit(&ip_key, 20);
        record_login_log(&state, req.username.trim(), &client_ip, &headers, "failed").await;
        return Err(AppError::Unauthorized("用户名或密码错误".to_string()));
    };

    if !AuthService::verify_password(&req.password, &user.password_hash) {
        state.auth.record_login_failure(&client_key);
        state.auth.record_login_failure_with_limit(&ip_key, 20);
        record_login_log(&state, &user.username, &client_ip, &headers, "failed").await;
        return Err(AppError::Unauthorized(
            "用户名或密码错误".to_string(),
        ));
    }

    // Check 2FA (TOTP) if enabled, atomically advancing `totp_last_step` to block code replay
    // and applying an account-wide bucket once the password matches to deter distributed guessing.
    if let Some(secret) = get_enabled_totp_secret(&state).await? {
        let totp_user_key = format!("totp_user:{}", user.id);
        let Some(code) = req.totp_code.as_deref().filter(|s| !s.is_empty()) else {
            return Err(AppError::Unauthorized("TOTP_REQUIRED".to_string()));
        };
        if let Err(e) = state.auth.check_rate_limit(&totp_user_key) {
            record_login_log(&state, &user.username, &client_ip, &headers, "rate_limited").await;
            return Err(e);
        }
        let now_unix = Utc::now().timestamp().max(0) as u64;
        let mut tx = state.pool.begin_with("BEGIN IMMEDIATE").await?;
        let last_step: Option<u64> = sqlx::query_scalar::<_, String>(
            "SELECT value FROM settings WHERE key = 'totp_last_step'",
        )
        .fetch_optional(&mut *tx)
        .await?
        .and_then(|v| v.parse::<u64>().ok());

        let Some(matched_step) = totp::verify_totp_step(&secret, code, now_unix, last_step) else {
            drop(tx);
            state.auth.record_login_failure(&client_key);
            state.auth.record_login_failure_with_limit(&ip_key, 20);
            state.auth.record_login_failure_with_limit(&totp_user_key, 10);
            record_login_log(&state, &user.username, &client_ip, &headers, "failed").await;
            return Err(AppError::Unauthorized("两步验证码错误或已过期".to_string()));
        };

        let now = Utc::now().to_rfc3339();
        sqlx::query(
            "INSERT INTO settings (key, value, updated_at) VALUES ('totp_last_step', ?, ?)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
        )
        .bind(matched_step.to_string())
        .bind(&now)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        state.auth.reset_login_failures(&totp_user_key);
    }

    state.auth.reset_login_failures(&client_key);
    state.auth.reset_login_failures(&ip_key);
    record_login_log(&state, &user.username, &client_ip, &headers, "success").await;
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
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Extension(claims): Extension<Claims>,
    Json(req): Json<ChangePasswordRequest>,
) -> AppResult<Json<serde_json::Value>> {
    let client_ip = extract_client_ip(&headers, peer.ip(), &state.config.trusted_proxies);
    let user = verify_current_user_password(&state, &claims.sub, &client_ip, &req.current_password)
        .await?;

    let new_hash = AuthService::hash_password(&req.new_password)?;
    let now = Utc::now().to_rfc3339();

    sqlx::query("UPDATE users SET password_hash = ?, updated_at = ? WHERE id = ?")
        .bind(&new_hash)
        .bind(&now)
        .bind(&user.id)
        .execute(&state.pool)
        .await?;

    reset_sensitive_failures(&state, &claims.sub, &client_ip);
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
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Extension(claims): Extension<Claims>,
    Json(req): Json<ChangeUsernameRequest>,
) -> AppResult<Json<AuthResponse>> {
    let new_username = req.new_username.trim();
    if new_username.len() < 2 || new_username.len() > 64 {
        return Err(AppError::BadRequest("用户名长度须为 2~64 位".to_string()));
    }
    let client_ip = extract_client_ip(&headers, peer.ip(), &state.config.trusted_proxies);
    let user = verify_current_user_password(&state, &claims.sub, &client_ip, &req.password).await?;

    let now = Utc::now().to_rfc3339();
    sqlx::query("UPDATE users SET username = ?, updated_at = ? WHERE id = ?")
        .bind(new_username)
        .bind(&now)
        .bind(&user.id)
        .execute(&state.pool)
        .await?;

    reset_sensitive_failures(&state, &claims.sub, &client_ip);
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

fn sensitive_rate_limit_keys(user_id: &str, client_ip: &str) -> (String, String) {
    (
        format!("sensitive_user:{user_id}"),
        format!("sensitive_ip:{client_ip}"),
    )
}

fn check_sensitive_rate_limit(state: &AppState, user_id: &str, client_ip: &str) -> AppResult<()> {
    let (user_key, ip_key) = sensitive_rate_limit_keys(user_id, client_ip);
    state
        .auth
        .check_rate_limit(&ip_key)
        .and_then(|_| state.auth.check_rate_limit(&user_key))
}

fn record_sensitive_failure(state: &AppState, user_id: &str, client_ip: &str) {
    let (user_key, ip_key) = sensitive_rate_limit_keys(user_id, client_ip);
    state.auth.record_login_failure(&user_key);
    state.auth.record_login_failure_with_limit(&ip_key, 20);
}

fn reset_sensitive_failures(state: &AppState, user_id: &str, client_ip: &str) {
    let (user_key, ip_key) = sensitive_rate_limit_keys(user_id, client_ip);
    state.auth.reset_login_failures(&user_key);
    state.auth.reset_login_failures(&ip_key);
}

async fn verify_current_user_password(
    state: &AppState,
    user_id: &str,
    client_ip: &str,
    password: &str,
) -> AppResult<User> {
    check_sensitive_rate_limit(state, user_id, client_ip)?;
    let user: User = sqlx::query_as("SELECT * FROM users WHERE id = ?")
        .bind(user_id)
        .fetch_optional(&state.pool)
        .await?
        .ok_or_else(|| AppError::NotFound("User not found".to_string()))?;
    if !AuthService::verify_password(password, &user.password_hash) {
        record_sensitive_failure(state, user_id, client_ip);
        return Err(AppError::BadRequest("当前密码不正确".to_string()));
    }
    Ok(user)
}

pub async fn twofa_setup(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Extension(claims): Extension<Claims>,
    Json(req): Json<TwoFaPasswordRequest>,
) -> AppResult<Json<serde_json::Value>> {
    let client_ip = extract_client_ip(&headers, peer.ip(), &state.config.trusted_proxies);
    let user = verify_current_user_password(&state, &claims.sub, &client_ip, &req.password).await?;
    reset_sensitive_failures(&state, &claims.sub, &client_ip);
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

    let uri = totp::build_otpauth_uri(&user.username, &secret);
    Ok(Json(serde_json::json!({
        "secret": secret,
        "otpauth_uri": uri,
    })))
}

pub async fn twofa_enable(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Extension(claims): Extension<Claims>,
    Json(req): Json<TwoFaVerifyRequest>,
) -> AppResult<Json<serde_json::Value>> {
    let client_ip = extract_client_ip(&headers, peer.ip(), &state.config.trusted_proxies);
    let user = verify_current_user_password(&state, &claims.sub, &client_ip, &req.password).await?;

    let secret: String = sqlx::query_scalar::<_, String>(
        "SELECT value FROM settings WHERE key = 'totp_pending_secret'",
    )
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| AppError::BadRequest("请先生成两步验证密钥".to_string()))?;

    let now_unix = Utc::now().timestamp().max(0) as u64;
    let Some(matched_step) = totp::verify_totp_step(&secret, &req.code, now_unix, None) else {
        record_sensitive_failure(&state, &claims.sub, &client_ip);
        return Err(AppError::BadRequest("6 位验证码校验失败，请重试".to_string()));
    };

    let now = Utc::now().to_rfc3339();
    let mut tx = state.pool.begin_with("BEGIN IMMEDIATE").await?;
    sqlx::query(
        "INSERT INTO settings (key, value, updated_at) VALUES ('totp_secret', ?, ?)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
    )
    .bind(&secret)
    .bind(&now)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO settings (key, value, updated_at) VALUES ('totp_last_step', ?, ?)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
    )
    .bind(matched_step.to_string())
    .bind(&now)
    .execute(&mut *tx)
    .await?;
    sqlx::query("DELETE FROM settings WHERE key = 'totp_pending_secret'")
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;

    reset_sensitive_failures(&state, &claims.sub, &client_ip);
    // Revoke previously issued sessions and return a fresh JWT for the current caller
    state.auth.bump_token_version(&state.pool).await?;
    let new_token = state.auth.issue_token(&user.id, &user.username)?;

    Ok(Json(serde_json::json!({ "enabled": true, "token": new_token })))
}

pub async fn twofa_disable(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Extension(claims): Extension<Claims>,
    Json(req): Json<TwoFaPasswordRequest>,
) -> AppResult<Json<serde_json::Value>> {
    let client_ip = extract_client_ip(&headers, peer.ip(), &state.config.trusted_proxies);
    let user = verify_current_user_password(&state, &claims.sub, &client_ip, &req.password).await?;

    sqlx::query(
        "DELETE FROM settings WHERE key IN ('totp_secret', 'totp_pending_secret', 'totp_last_step')",
    )
    .execute(&state.pool)
    .await?;

    reset_sensitive_failures(&state, &claims.sub, &client_ip);
    state.auth.bump_token_version(&state.pool).await?;
    let new_token = state.auth.issue_token(&user.id, &user.username)?;

    Ok(Json(serde_json::json!({ "enabled": false, "token": new_token })))
}

async fn get_enabled_totp_secret(state: &AppState) -> AppResult<Option<String>> {
    let val: Option<String> =
        sqlx::query_scalar("SELECT value FROM settings WHERE key = 'totp_secret'")
            .fetch_optional(&state.pool)
            .await?;
    Ok(val.filter(|s| !s.trim().is_empty()))
}

fn extract_client_ip(headers: &HeaderMap, raw_peer: IpAddr, trusted_proxies: &[IpNet]) -> String {
    let peer = canonicalize_ip(raw_peer);
    if !is_trusted_proxy(peer, trusted_proxies) {
        return peer.to_string();
    }

    let mut last_trusted: Option<IpAddr> = None;
    'xff: for header_val in headers.get_all("x-forwarded-for").iter().rev() {
        let Ok(xff) = header_val.to_str() else {
            break 'xff;
        };
        for part in xff.rsplit(',') {
            let Ok(parsed) = part.trim().parse::<IpAddr>() else {
                break 'xff;
            };
            let candidate = canonicalize_ip(parsed);
            if !is_trusted_proxy(candidate, trusted_proxies) {
                return candidate.to_string();
            }
            last_trusted = Some(candidate);
        }
    }
    if let Some(trusted_ip) = last_trusted {
        return trusted_ip.to_string();
    }

    if let Some(real_ip) = headers
        .get("x-real-ip")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<IpAddr>().ok())
    {
        return canonicalize_ip(real_ip).to_string();
    }

    peer.to_string()
}

async fn record_login_log(
    state: &AppState,
    username: &str,
    ip: &str,
    headers: &HeaderMap,
    status: &str,
) {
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
    .bind(ip)
    .bind(&ua)
    .bind(status)
    .bind(&now)
    .execute(&state.pool)
    .await;
}
