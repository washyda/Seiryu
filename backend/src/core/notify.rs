use std::collections::HashMap;
use std::sync::OnceLock;
use std::time::Duration;

use lettre::{
    AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor,
    message::Mailbox,
    transport::smtp::authentication::Credentials,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::SqlitePool;

use crate::error::{AppError, AppResult};
use crate::models::NotificationChannel;

pub const MASKED_SECRET: &str = "********";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SmtpConfig {
    pub host: String,
    pub port: u16,
    /// "ssl" (implicit TLS, 465) | "starttls" (587) | "none" (plain)
    #[serde(default = "default_tls_mode")]
    pub tls_mode: String,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub password: String,
    pub from: String,
    pub to: Vec<String>,
}

fn default_tls_mode() -> String {
    "ssl".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WebhookConfig {
    pub url: String,
    #[serde(default = "default_method")]
    pub method: String,
    #[serde(default)]
    pub headers: HashMap<String, String>,
    /// Optional template containing `{{title}}` and `{{content}}`.
    /// Defaults to JSON `{"title":"...","content":"..."}`.
    #[serde(default)]
    pub body_template: Option<String>,
}

fn default_method() -> String {
    "POST".to_string()
}

pub fn validate_channel_config(kind: &str, config: &Value) -> AppResult<()> {
    match kind {
        "smtp" => {
            let cfg: SmtpConfig = serde_json::from_value(config.clone())
                .map_err(|e| AppError::BadRequest(format!("Invalid SMTP config: {e}")))?;
            if cfg.host.trim().is_empty() {
                return Err(AppError::BadRequest("SMTP host is required".to_string()));
            }
            if cfg.port == 0 {
                return Err(AppError::BadRequest("SMTP port must be > 0".to_string()));
            }
            if !matches!(cfg.tls_mode.as_str(), "ssl" | "starttls" | "none") {
                return Err(AppError::BadRequest(
                    "SMTP tls_mode must be 'ssl', 'starttls', or 'none'".to_string(),
                ));
            }
            cfg.from
                .parse::<Mailbox>()
                .map_err(|e| AppError::BadRequest(format!("Invalid SMTP 'from' address: {e}")))?;
            if cfg.to.is_empty() {
                return Err(AppError::BadRequest(
                    "At least one recipient in 'to' is required".to_string(),
                ));
            }
            for addr in &cfg.to {
                addr.parse::<Mailbox>().map_err(|e| {
                    AppError::BadRequest(format!("Invalid SMTP recipient '{addr}': {e}"))
                })?;
            }
            Ok(())
        }
        "webhook" => {
            let cfg: WebhookConfig = serde_json::from_value(config.clone())
                .map_err(|e| AppError::BadRequest(format!("Invalid Webhook config: {e}")))?;
            if !(cfg.url.starts_with("http://") || cfg.url.starts_with("https://")) {
                return Err(AppError::BadRequest(
                    "Webhook URL must start with http:// or https://".to_string(),
                ));
            }
            Ok(())
        }
        other => Err(AppError::BadRequest(format!(
            "Unsupported notification channel kind: '{other}'"
        ))),
    }
}

/// Masks sensitive credentials (e.g. SMTP password) before returning config to the UI.
pub fn mask_channel_config(kind: &str, config_json: &str) -> Value {
    let mut val: Value = serde_json::from_str(config_json).unwrap_or_else(|_| json!({}));
    if kind == "smtp" {
        if let Some(obj) = val.as_object_mut() {
            if let Some(pw) = obj.get("password").and_then(|v| v.as_str()) {
                if !pw.is_empty() {
                    obj.insert("password".to_string(), Value::String(MASKED_SECRET.to_string()));
                }
            }
        }
    }
    val
}

/// Preserves existing stored SMTP password when client sends empty/masked password on update.
pub fn merge_masked_secret(kind: &str, existing_json: &str, incoming: &mut Value) {
    if kind != "smtp" {
        return;
    }
    let existing: Value = serde_json::from_str(existing_json).unwrap_or_else(|_| json!({}));
    if let (Some(old_pw), Some(obj)) = (
        existing.get("password").and_then(|v| v.as_str()),
        incoming.as_object_mut(),
    ) {
        let should_keep = match obj.get("password").and_then(|v| v.as_str()) {
            None => true,
            Some(s) if s.is_empty() || s == MASKED_SECRET => true,
            _ => false,
        };
        if should_keep {
            obj.insert("password".to_string(), Value::String(old_pw.to_string()));
        }
    }
}

pub async fn send_to_channel(
    channel: &NotificationChannel,
    title: &str,
    content: &str,
) -> AppResult<()> {
    match channel.kind.as_str() {
        "smtp" => {
            let cfg: SmtpConfig = serde_json::from_str(&channel.config_json)
                .map_err(|e| AppError::Internal(format!("Corrupt SMTP config: {e}")))?;
            send_smtp(&cfg, title, content).await
        }
        "webhook" => {
            let cfg: WebhookConfig = serde_json::from_str(&channel.config_json)
                .map_err(|e| AppError::Internal(format!("Corrupt Webhook config: {e}")))?;
            send_webhook(&cfg, title, content).await
        }
        other => Err(AppError::BadRequest(format!(
            "Unknown channel kind '{other}'"
        ))),
    }
}

async fn send_smtp(cfg: &SmtpConfig, title: &str, content: &str) -> AppResult<()> {
    let from: Mailbox = cfg
        .from
        .parse()
        .map_err(|e| AppError::BadRequest(format!("Invalid from address: {e}")))?;

    let mut builder = Message::builder().from(from).subject(title);
    for addr in &cfg.to {
        let mailbox: Mailbox = addr
            .parse()
            .map_err(|e| AppError::BadRequest(format!("Invalid recipient '{addr}': {e}")))?;
        builder = builder.to(mailbox);
    }

    let email = builder
        .body(content.to_string())
        .map_err(|e| AppError::Internal(format!("Failed to build email: {e}")))?;

    let mut transport_builder = match cfg.tls_mode.as_str() {
        "ssl" => AsyncSmtpTransport::<Tokio1Executor>::relay(&cfg.host)
            .map_err(|e| AppError::BadRequest(format!("SMTP relay error: {e}")))?,
        "starttls" => AsyncSmtpTransport::<Tokio1Executor>::starttls_relay(&cfg.host)
            .map_err(|e| AppError::BadRequest(format!("SMTP STARTTLS error: {e}")))?,
        _ => AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(&cfg.host),
    }
    .port(cfg.port)
    .timeout(Some(Duration::from_secs(15)));

    if !cfg.username.is_empty() {
        transport_builder = transport_builder
            .credentials(Credentials::new(cfg.username.clone(), cfg.password.clone()));
    }

    let mailer = transport_builder.build();
    mailer
        .send(email)
        .await
        .map_err(|e| AppError::Internal(format!("SMTP send failed: {e}")))?;

    Ok(())
}

pub(crate) fn shared_http_client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .pool_max_idle_per_host(4)
            .build()
            .expect("shared reqwest client")
    })
}

async fn send_webhook(cfg: &WebhookConfig, title: &str, content: &str) -> AppResult<()> {
    let client = shared_http_client();

    let method = reqwest::Method::from_bytes(cfg.method.to_uppercase().as_bytes())
        .unwrap_or(reqwest::Method::POST);

    let mut req = client
        .request(method, &cfg.url)
        .timeout(Duration::from_secs(15));
    let mut has_content_type = false;
    for (k, v) in &cfg.headers {
        if k.eq_ignore_ascii_case("content-type") {
            has_content_type = true;
        }
        req = req.header(k, v);
    }

    if let Some(template) = cfg.body_template.as_deref().filter(|t| !t.trim().is_empty()) {
        let escaped_title = escape_json_inner(title);
        let escaped_content = escape_json_inner(content);
        let rendered = template
            .replace("{{title}}", &escaped_title)
            .replace("{{content}}", &escaped_content);
        if !has_content_type {
            req = req.header("content-type", "application/json");
        }
        req = req.body(rendered);
    } else {
        req = req.json(&json!({
            "title": title,
            "content": content,
        }));
    }

    let resp = req
        .send()
        .await
        .map_err(|e| AppError::Internal(format!("Webhook request failed: {e}")))?;

    if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        return Err(AppError::Internal(format!(
            "Webhook returned HTTP {status}: {body}"
        )));
    }

    Ok(())
}

fn escape_json_inner(s: &str) -> String {
    let serialized = serde_json::to_string(s).unwrap_or_else(|_| "\"\"".to_string());
    serialized
        .strip_prefix('"')
        .and_then(|v| v.strip_suffix('"'))
        .unwrap_or("")
        .to_string()
}

/// Dispatches notifications to matching enabled channels.
/// - `event_success == Some(true)`  -> channels with `enabled = 1 AND on_success = 1`
/// - `event_success == Some(false)` -> channels with `enabled = 1 AND on_failure = 1`
/// - `event_success == None`        -> explicit script `emit` call -> all `enabled = 1` channels
pub async fn dispatch_notifications(
    pool: &SqlitePool,
    title: &str,
    content: &str,
    event_success: Option<bool>,
) -> Vec<(String, Result<(), String>)> {
    let query = match event_success {
        Some(true) => {
            "SELECT * FROM notification_channels WHERE enabled = 1 AND on_success = 1"
        }
        Some(false) => {
            "SELECT * FROM notification_channels WHERE enabled = 1 AND on_failure = 1"
        }
        None => "SELECT * FROM notification_channels WHERE enabled = 1",
    };

    let channels: Vec<NotificationChannel> = match sqlx::query_as(query).fetch_all(pool).await {
        Ok(list) => list,
        Err(e) => {
            tracing::error!(error = %e, "Failed to query notification channels");
            return vec![];
        }
    };

    let mut outcomes = Vec::with_capacity(channels.len());
    for ch in channels {
        let res = send_to_channel(&ch, title, content).await;
        if let Err(ref e) = res {
            tracing::warn!(channel = %ch.name, kind = %ch.kind, error = %e, "Notification delivery failed");
        }
        outcomes.push((ch.id, res.map_err(|e| e.to_string())));
    }
    outcomes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_and_masks_smtp_config() {
        let valid = json!({
            "host": "smtp.example.com",
            "port": 465,
            "tls_mode": "ssl",
            "username": "bot@example.com",
            "password": "top-secret-password",
            "from": "Seiryu <bot@example.com>",
            "to": ["user@example.com"]
        });
        assert!(validate_channel_config("smtp", &valid).is_ok());

        let masked = mask_channel_config("smtp", &valid.to_string());
        assert_eq!(masked["password"], MASKED_SECRET);

        let mut incoming = json!({
            "host": "smtp.example.com",
            "port": 465,
            "tls_mode": "ssl",
            "username": "bot@example.com",
            "password": MASKED_SECRET,
            "from": "Seiryu <bot@example.com>",
            "to": ["user@example.com"]
        });
        merge_masked_secret("smtp", &valid.to_string(), &mut incoming);
        assert_eq!(incoming["password"], "top-secret-password");
    }

    #[test]
    fn rejects_invalid_webhook_and_smtp() {
        assert!(validate_channel_config("webhook", &json!({"url": "ftp://bad"})).is_err());
        assert!(validate_channel_config("smtp", &json!({"host": "", "port": 465, "from": "a@b.com", "to": ["c@d.com"]})).is_err());
    }
}
