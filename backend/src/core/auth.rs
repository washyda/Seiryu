use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use argon2::{
    Algorithm, Argon2, Params, PasswordHash, PasswordHasher, PasswordVerifier, Version,
    password_hash::SaltString,
};
use chrono::{Duration as ChronoDuration, Utc};
use dashmap::DashMap;
use jsonwebtoken::{DecodingKey, EncodingKey, Header, Validation, decode, encode};
use serde::{Deserialize, Serialize};
use sqlx::SqlitePool;

use crate::error::{AppError, AppResult};

const JWT_TTL_HOURS: i64 = 24 * 7; // 7 days
const MAX_FAILED_ATTEMPTS: u32 = 8;
const LOCKOUT_SECS: u64 = 300; // 5 minutes
const WS_TICKET_TTL_SECS: u64 = 30;

fn default_role() -> String {
    "admin".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Claims {
    pub sub: String,
    pub username: String,
    pub exp: usize,
    pub iat: usize,
    #[serde(default)]
    pub ver: u64,
    #[serde(default = "default_role")]
    pub role: String,
    #[serde(default)]
    pub scopes: Option<String>,
}

impl Claims {
    pub fn is_api_app(&self) -> bool {
        self.role == "app"
    }
}

#[derive(Debug, Clone)]
struct RateLimitEntry {
    failures: u32,
    window_start: Instant,
    locked_until: Option<Instant>,
}

pub struct AuthService {
    jwt_secret: String,
    token_version: AtomicU64,
    rate_limits: DashMap<String, RateLimitEntry>,
    ws_tickets: DashMap<String, (Claims, Instant)>,
}

impl AuthService {
    pub async fn init(pool: &SqlitePool, configured_secret: Option<String>) -> AppResult<Self> {
        let jwt_secret = match configured_secret {
            Some(s) if !s.trim().is_empty() => s,
            _ => load_or_create_jwt_secret(pool).await?,
        };
        let token_version = load_token_version(pool).await?;

        Ok(Self {
            jwt_secret,
            token_version: AtomicU64::new(token_version),
            rate_limits: DashMap::new(),
            ws_tickets: DashMap::new(),
        })
    }

    pub fn new_with_secret(jwt_secret: String) -> Self {
        Self {
            jwt_secret,
            token_version: AtomicU64::new(0),
            rate_limits: DashMap::new(),
            ws_tickets: DashMap::new(),
        }
    }

    pub async fn bump_token_version(&self, pool: &SqlitePool) -> AppResult<u64> {
        let next = self.token_version.fetch_add(1, Ordering::SeqCst) + 1;
        let now = Utc::now().to_rfc3339();
        sqlx::query(
            "INSERT INTO settings (key, value, updated_at) VALUES ('auth_token_version', ?, ?)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
        )
        .bind(next.to_string())
        .bind(&now)
        .execute(pool)
        .await?;
        Ok(next)
    }

    pub fn issue_ws_ticket(&self, claims: Claims) -> String {
        let now = Instant::now();
        if self.ws_tickets.len() > 64 {
            self.ws_tickets.retain(|_, (_, exp)| *exp > now);
        }
        let ticket = format!(
            "wst_{}{}",
            uuid::Uuid::new_v4().simple(),
            &uuid::Uuid::new_v4().simple().to_string()[..8]
        );
        self.ws_tickets.insert(
            ticket.clone(),
            (claims, now + Duration::from_secs(WS_TICKET_TTL_SECS)),
        );
        ticket
    }

    pub fn consume_ws_ticket(&self, ticket: &str) -> AppResult<Claims> {
        let Some((_, (claims, expires_at))) = self.ws_tickets.remove(ticket) else {
            return Err(AppError::Unauthorized("Invalid or consumed WebSocket ticket".to_string()));
        };
        if Instant::now() > expires_at {
            return Err(AppError::Unauthorized("Expired WebSocket ticket".to_string()));
        }
        if !claims.is_api_app() && claims.ver < self.token_version.load(Ordering::SeqCst) {
            return Err(AppError::Unauthorized("Token has been revoked".to_string()));
        }
        Ok(claims)
    }

    fn argon2() -> Argon2<'static> {
        // Low-memory Argon2id parameters (4 MiB) to stay well within <20MB RSS target
        let params = Params::new(4096, 3, 1, None).expect("valid argon2 params");
        Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
    }

    pub fn hash_password(password: &str) -> AppResult<String> {
        if password.len() < 6 {
            return Err(AppError::BadRequest(
                "Password must be at least 6 characters".to_string(),
            ));
        }
        let salt_bytes = *uuid::Uuid::new_v4().as_bytes();
        let salt = SaltString::encode_b64(&salt_bytes)
            .map_err(|e| AppError::Internal(format!("Salt generation failed: {e}")))?;
        let hash = Self::argon2()
            .hash_password(password.as_bytes(), &salt)
            .map_err(|e| AppError::Internal(format!("Password hashing failed: {e}")))?;
        Ok(hash.to_string())
    }

    pub fn verify_password(password: &str, hash: &str) -> bool {
        let Ok(parsed) = PasswordHash::new(hash) else {
            return false;
        };
        Self::argon2()
            .verify_password(password.as_bytes(), &parsed)
            .is_ok()
    }

    pub fn issue_token(&self, user_id: &str, username: &str) -> AppResult<String> {
        let now = Utc::now();
        let exp = (now + ChronoDuration::hours(JWT_TTL_HOURS)).timestamp() as usize;
        let claims = Claims {
            sub: user_id.to_string(),
            username: username.to_string(),
            iat: now.timestamp() as usize,
            exp,
            ver: self.token_version.load(Ordering::SeqCst),
            role: "admin".to_string(),
            scopes: None,
        };
        encode(
            &Header::default(),
            &claims,
            &EncodingKey::from_secret(self.jwt_secret.as_bytes()),
        )
        .map_err(|e| AppError::Internal(format!("JWT sign failed: {e}")))
    }

    pub fn verify_token(&self, token: &str) -> AppResult<Claims> {
        let data = decode::<Claims>(
            token,
            &DecodingKey::from_secret(self.jwt_secret.as_bytes()),
            &Validation::default(),
        )
        .map_err(|_| AppError::Unauthorized("Invalid or expired token".to_string()))?;
        let min_ver = self.token_version.load(Ordering::SeqCst);
        if data.claims.ver < min_ver {
            return Err(AppError::Unauthorized("Token has been revoked".to_string()));
        }
        Ok(data.claims)
    }

    pub fn check_rate_limit(&self, key: &str) -> AppResult<()> {
        if let Some(entry) = self.rate_limits.get(key) {
            if let Some(until) = entry.locked_until {
                let now = Instant::now();
                if now < until {
                    let rem = (until - now).as_secs().max(1);
                    return Err(AppError::TooManyRequests(format!(
                        "Too many failed login attempts. Try again in {rem}s"
                    )));
                }
            }
        }
        Ok(())
    }

    pub fn record_login_failure(&self, key: &str) {
        self.record_login_failure_with_limit(key, MAX_FAILED_ATTEMPTS);
    }

    pub fn record_login_failure_with_limit(&self, key: &str, max_attempts: u32) {
        let now = Instant::now();
        let window = Duration::from_secs(LOCKOUT_SECS);
        if self.rate_limits.len() >= 2048 {
            self.rate_limits.retain(|_, v| {
                v.locked_until.is_some_and(|u| now < u)
                    || now.duration_since(v.window_start) <= window
            });
            if self.rate_limits.len() >= 4096 && !self.rate_limits.contains_key(key) {
                // Evict oldest entries instead of clearing the entire table; evict unlocked entries first
                // so a burst of distinct spoofed keys cannot wipe actively locked buckets.
                let mut candidates: Vec<(String, bool, Instant)> = self
                    .rate_limits
                    .iter()
                    .map(|e| {
                        let is_locked = e.value().locked_until.is_some_and(|u| now < u);
                        (e.key().clone(), is_locked, e.value().window_start)
                    })
                    .collect();
                let target_len = 3840usize;
                if candidates.len() > target_len {
                    let remove_count = candidates.len() - target_len;
                    candidates.sort_by_key(|(_, is_locked, window_start)| (*is_locked, *window_start));
                    for (evict_key, _, _) in candidates.into_iter().take(remove_count) {
                        self.rate_limits.remove(&evict_key);
                    }
                }
            }
        }

        let mut entry = self
            .rate_limits
            .entry(key.to_string())
            .or_insert(RateLimitEntry {
                failures: 0,
                window_start: now,
                locked_until: None,
            });

        if now.duration_since(entry.window_start) > window {
            entry.failures = 0;
            entry.window_start = now;
            entry.locked_until = None;
        }

        entry.failures += 1;
        if entry.failures >= max_attempts {
            entry.locked_until = Some(now + window);
        }
    }

    pub fn reset_login_failures(&self, key: &str) {
        self.rate_limits.remove(key);
    }
}

async fn load_or_create_jwt_secret(pool: &SqlitePool) -> AppResult<String> {
    let existing: Option<(String,)> =
        sqlx::query_as("SELECT value FROM settings WHERE key = 'jwt_secret'")
            .fetch_optional(pool)
            .await?;

    if let Some((secret,)) = existing {
        if !secret.is_empty() {
            return Ok(secret);
        }
    }

    let secret = format!("{}{}", uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO settings (key, value, updated_at) VALUES ('jwt_secret', ?, ?)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
    )
    .bind(&secret)
    .bind(&now)
    .execute(pool)
    .await?;

    Ok(secret)
}

async fn load_token_version(pool: &SqlitePool) -> AppResult<u64> {
    let existing: Option<(String,)> =
        sqlx::query_as("SELECT value FROM settings WHERE key = 'auth_token_version'")
            .fetch_optional(pool)
            .await?;
    Ok(existing
        .and_then(|(v,)| v.parse::<u64>().ok())
        .unwrap_or(0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn password_hash_and_verify() {
        let hash = AuthService::hash_password("s3cr3tPass!").unwrap();
        assert!(AuthService::verify_password("s3cr3tPass!", &hash));
        assert!(!AuthService::verify_password("wrongPass", &hash));
        assert!(AuthService::hash_password("short").is_err());
    }

    #[test]
    fn jwt_issue_and_verify() {
        let auth = AuthService::new_with_secret("test-secret-key".to_string());
        let token = auth.issue_token("uid-1", "admin").unwrap();
        let claims = auth.verify_token(&token).unwrap();
        assert_eq!(claims.sub, "uid-1");
        assert_eq!(claims.username, "admin");

        let other = AuthService::new_with_secret("different-secret".to_string());
        assert!(other.verify_token(&token).is_err());
    }

    #[test]
    fn rate_limit_blocks_after_threshold() {
        let auth = AuthService::new_with_secret("sec".to_string());
        for _ in 0..MAX_FAILED_ATTEMPTS {
            assert!(auth.check_rate_limit("127.0.0.1").is_ok());
            auth.record_login_failure("127.0.0.1");
        }
        assert!(matches!(
            auth.check_rate_limit("127.0.0.1"),
            Err(AppError::TooManyRequests(_))
        ));
        auth.reset_login_failures("127.0.0.1");
        assert!(auth.check_rate_limit("127.0.0.1").is_ok());
    }

    #[test]
    fn rate_limit_evicts_oldest_unlocked_without_clearing_locked() {
        let auth = AuthService::new_with_secret("sec".to_string());
        for _ in 0..MAX_FAILED_ATTEMPTS {
            auth.record_login_failure("ip:victim-attacker");
        }
        assert!(matches!(
            auth.check_rate_limit("ip:victim-attacker"),
            Err(AppError::TooManyRequests(_))
        ));

        for i in 0..4200 {
            auth.record_login_failure(&format!("ip:noise-{i}"));
        }

        assert!(auth.rate_limits.len() <= 4096);
        assert!(matches!(
            auth.check_rate_limit("ip:victim-attacker"),
            Err(AppError::TooManyRequests(_))
        ));
    }
}
