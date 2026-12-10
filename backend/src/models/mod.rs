use serde::{Deserialize, Serialize};
use sqlx::FromRow;

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct Task {
    pub id: String,
    pub name: String,
    pub script_path: String,
    pub runtime: String,
    pub cron_expr: Option<String>,
    pub enabled: i64,
    pub pinned: i64,
    pub labels: String,
    pub subscription_id: Option<String>,
    pub cron_locked: i64,
    pub timeout_secs: i64,
    pub precache_status: String,
    pub precache_error: Option<String>,
    pub last_run_id: Option<String>,
    pub last_status: Option<String>,
    pub last_duration_ms: Option<i64>,
    pub last_run_at: Option<String>,
    pub next_run_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskView {
    #[serde(flatten)]
    pub task: Task,
    pub is_running: bool,
    pub active_run_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct TaskRun {
    pub id: String,
    pub task_id: String,
    pub trigger_type: String,
    pub status: String,
    pub pid: Option<i64>,
    pub exit_code: Option<i64>,
    pub started_at: String,
    pub finished_at: Option<String>,
    pub duration_ms: Option<i64>,
    pub log_path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct TaskRunWithName {
    pub id: String,
    pub task_id: String,
    pub task_name: String,
    pub script_path: String,
    pub trigger_type: String,
    pub status: String,
    pub pid: Option<i64>,
    pub exit_code: Option<i64>,
    pub started_at: String,
    pub finished_at: Option<String>,
    pub duration_ms: Option<i64>,
    pub log_path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct EnvVar {
    pub id: String,
    pub key: String,
    pub value: String,
    pub remark: String,
    pub enabled: i64,
    pub sort_order: i64,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct EnvMergeRule {
    pub key: String,
    pub delimiter: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct User {
    pub id: String,
    pub username: String,
    #[serde(skip_serializing)]
    pub password_hash: String,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct NotificationChannel {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub enabled: i64,
    pub on_success: i64,
    pub on_failure: i64,
    pub config_json: String,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScriptEntry {
    pub path: String,
    pub name: String,
    pub size_bytes: u64,
    pub modified_at: Option<String>,
    pub runtime: String,
    pub task_id: Option<String>,
    pub cron_expr: Option<String>,
    pub enabled: Option<bool>,
    pub precache_status: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct Subscription {
    pub id: String,
    pub name: String,
    pub url: String,
    pub sub_type: String,
    pub branch: String,
    pub whitelist: String,
    pub blacklist: String,
    pub proxy_url: String,
    pub cron_expr: Option<String>,
    pub enabled: i64,
    pub status: String,
    pub last_sync_at: Option<String>,
    pub last_log: String,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct LoginLog {
    pub id: String,
    pub username: String,
    pub ip: String,
    pub user_agent: String,
    pub status: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct ApiApp {
    pub id: String,
    pub name: String,
    pub client_id: String,
    #[serde(skip_serializing)]
    pub secret_hash: String,
    pub token_prefix: String,
    pub scopes: String,
    pub enabled: i64,
    pub last_used_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}
