use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use axum::{
    Json,
    extract::{Path as AxumPath, State},
};
use chrono::Utc;
use dashmap::DashMap;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::SqlitePool;
use tokio::process::Command;

use crate::AppState;
use crate::api::system::resolve_default_timeout;
use crate::config::AppConfig;
use crate::core::parser::{normalize_cron_expr, normalize_existing_script_path, parse_script_metadata, sanitize_script_path};
use crate::core::runner::TaskRunner;
use crate::core::runtime::detect_runtime;
use crate::error::{AppError, AppResult};
use crate::models::Subscription;

const MAX_SINGLE_FILE_BYTES: usize = 4 * 1024 * 1024; // 4 MiB

struct SubSyncGuard {
    map: Arc<DashMap<String, ()>>,
    id: String,
}

impl Drop for SubSyncGuard {
    fn drop(&mut self) {
        self.map.remove(&self.id);
    }
}

fn try_acquire_sub_lock(active_subs: &Arc<DashMap<String, ()>>, id: &str) -> Option<SubSyncGuard> {
    match active_subs.entry(id.to_string()) {
        dashmap::mapref::entry::Entry::Occupied(_) => None,
        dashmap::mapref::entry::Entry::Vacant(v) => {
            v.insert(());
            Some(SubSyncGuard {
                map: Arc::clone(active_subs),
                id: id.to_string(),
            })
        }
    }
}

#[derive(Deserialize)]
pub struct CreateSubscriptionRequest {
    pub name: String,
    pub url: String,
    #[serde(default = "default_sub_type")]
    pub sub_type: String,
    #[serde(default)]
    pub branch: String,
    #[serde(default)]
    pub whitelist: String,
    #[serde(default)]
    pub blacklist: String,
    #[serde(default)]
    pub proxy_url: String,
    pub cron_expr: Option<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

fn default_sub_type() -> String {
    "file".to_string()
}

fn default_true() -> bool {
    true
}

#[derive(Deserialize)]
pub struct UpdateSubscriptionRequest {
    pub name: Option<String>,
    pub url: Option<String>,
    pub sub_type: Option<String>,
    pub branch: Option<String>,
    pub whitelist: Option<String>,
    pub blacklist: Option<String>,
    pub proxy_url: Option<String>,
    #[serde(default, deserialize_with = "crate::api::deserialize_nullable_patch")]
    pub cron_expr: Option<Option<String>>,
    pub enabled: Option<bool>,
}

#[derive(Serialize)]
pub struct SyncSubscriptionResponse {
    pub subscription: Subscription,
    pub synced_scripts: Vec<String>,
}

pub async fn list_subscriptions(State(state): State<AppState>) -> AppResult<Json<Vec<Subscription>>> {
    let rows: Vec<Subscription> =
        sqlx::query_as("SELECT * FROM subscriptions ORDER BY created_at DESC")
            .fetch_all(&state.pool)
            .await?;
    Ok(Json(rows))
}

fn validate_subscription_target(
    sub_type: &str,
    url: &str,
    branch: &str,
    proxy_url: &str,
) -> AppResult<()> {
    let url = url.trim();
    let branch = branch.trim();
    let proxy_url = proxy_url.trim();
    for (label, val) in [("链接", url), ("分支", branch), ("代理地址", proxy_url)] {
        if val.starts_with('-') || val.chars().any(|c| c.is_control()) {
            return Err(AppError::BadRequest(format!("{label}包含非法字符或前缀")));
        }
    }
    let valid_url = match sub_type {
        "repo" => {
            url.starts_with("http://")
                || url.starts_with("https://")
                || url.starts_with("ssh://")
                || url.starts_with("git://")
                || url.starts_with("git@")
        }
        _ => url.starts_with("http://") || url.starts_with("https://"),
    };
    if !valid_url {
        return Err(AppError::BadRequest(
            "订阅链接协议不受支持（仅支持 http/https，仓库另支持 ssh/git）".to_string(),
        ));
    }
    if !proxy_url.is_empty()
        && !(proxy_url.starts_with("http://") || proxy_url.starts_with("https://"))
    {
        return Err(AppError::BadRequest(
            "代理前缀必须以 http:// 或 https:// 开头".to_string(),
        ));
    }
    Ok(())
}

pub async fn create_subscription(
    State(state): State<AppState>,
    Json(req): Json<CreateSubscriptionRequest>,
) -> AppResult<Json<Subscription>> {
    let name = req.name.trim();
    let url = req.url.trim();
    if name.is_empty() || url.is_empty() {
        return Err(AppError::BadRequest("订阅名称与链接不能为空".to_string()));
    }
    if !matches!(req.sub_type.as_str(), "file" | "repo") {
        return Err(AppError::BadRequest(
            "订阅类型仅支持 'file'（单文件）或 'repo'（Git 仓库）".to_string(),
        ));
    }
    validate_subscription_target(&req.sub_type, url, &req.branch, &req.proxy_url)?;
    let cron_expr = match req.cron_expr {
        Some(c) if !c.trim().is_empty() => {
            normalize_cron_expr(&c)?;
            Some(c.trim().to_string())
        }
        _ => None,
    };

    let id = uuid::Uuid::now_v7().to_string();
    let now = Utc::now().to_rfc3339();

    sqlx::query(
        "INSERT INTO subscriptions
         (id, name, url, sub_type, branch, whitelist, blacklist, proxy_url, cron_expr, enabled, status, last_log, created_at, updated_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 'idle', '', ?, ?)",
    )
    .bind(&id)
    .bind(name)
    .bind(url)
    .bind(&req.sub_type)
    .bind(req.branch.trim())
    .bind(req.whitelist.trim())
    .bind(req.blacklist.trim())
    .bind(req.proxy_url.trim())
    .bind(&cron_expr)
    .bind(if req.enabled { 1 } else { 0 })
    .bind(&now)
    .bind(&now)
    .execute(&state.pool)
    .await?;

    let created: Subscription = sqlx::query_as("SELECT * FROM subscriptions WHERE id = ?")
        .bind(&id)
        .fetch_one(&state.pool)
        .await?;
    state.scheduler.reload();
    Ok(Json(created))
}

pub async fn update_subscription(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<UpdateSubscriptionRequest>,
) -> AppResult<Json<Subscription>> {
    let existing: Subscription = sqlx::query_as("SELECT * FROM subscriptions WHERE id = ?")
        .bind(&id)
        .fetch_optional(&state.pool)
        .await?
        .ok_or_else(|| AppError::NotFound(format!("Subscription not found: {id}")))?;

    let name = req.name.unwrap_or(existing.name).trim().to_string();
    let url = req.url.unwrap_or_else(|| existing.url.clone()).trim().to_string();
    if name.is_empty() || url.is_empty() {
        return Err(AppError::BadRequest("订阅名称与链接不能为空".to_string()));
    }
    let sub_type = req.sub_type.unwrap_or_else(|| existing.sub_type.clone());
    if !matches!(sub_type.as_str(), "file" | "repo") {
        return Err(AppError::BadRequest("Invalid sub_type".to_string()));
    }
    let branch = req
        .branch
        .unwrap_or_else(|| existing.branch.clone())
        .trim()
        .to_string();
    let whitelist = req.whitelist.unwrap_or(existing.whitelist).trim().to_string();
    let blacklist = req.blacklist.unwrap_or(existing.blacklist).trim().to_string();
    let proxy_url = req.proxy_url.unwrap_or(existing.proxy_url).trim().to_string();
    let target_changed =
        url != existing.url || branch != existing.branch || sub_type != existing.sub_type;
    validate_subscription_target(&sub_type, &url, &branch, &proxy_url)?;
    let cron_expr = match req.cron_expr {
        Some(Some(c)) if !c.trim().is_empty() => {
            normalize_cron_expr(&c)?;
            Some(c.trim().to_string())
        }
        Some(_) => None,
        None => existing.cron_expr,
    };
    let enabled = req
        .enabled
        .map(|b| if b { 1 } else { 0 })
        .unwrap_or(existing.enabled);
    let _sync_guard = if target_changed {
        Some(try_acquire_sub_lock(&state.active_subs, &id).ok_or_else(|| {
            AppError::Conflict("该订阅正在同步中，请等待完成后再修改源配置".to_string())
        })?)
    } else {
        None
    };
    let now = Utc::now().to_rfc3339();

    sqlx::query(
        "UPDATE subscriptions
         SET name = ?, url = ?, sub_type = ?, branch = ?, whitelist = ?, blacklist = ?, proxy_url = ?, cron_expr = ?, enabled = ?, updated_at = ?
         WHERE id = ?",
    )
    .bind(&name)
    .bind(&url)
    .bind(&sub_type)
    .bind(&branch)
    .bind(&whitelist)
    .bind(&blacklist)
    .bind(&proxy_url)
    .bind(&cron_expr)
    .bind(enabled)
    .bind(&now)
    .bind(&id)
    .execute(&state.pool)
    .await?;

    let updated: Subscription = sqlx::query_as("SELECT * FROM subscriptions WHERE id = ?")
        .bind(&id)
        .fetch_one(&state.pool)
        .await?;
    state.scheduler.reload();
    Ok(Json(updated))
}

pub async fn delete_subscription(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> AppResult<Json<Value>> {
    let _guard = try_acquire_sub_lock(&state.active_subs, &id)
        .ok_or_else(|| AppError::Conflict("该订阅正在同步中，请等待完成后再删除".to_string()))?;

    let exists: Option<(String,)> = sqlx::query_as("SELECT id FROM subscriptions WHERE id = ?")
        .bind(&id)
        .fetch_optional(&state.pool)
        .await?;
    if exists.is_none() {
        return Err(AppError::NotFound(format!("Subscription not found: {id}")));
    }

    let tracked_files: Vec<String> =
        sqlx::query_scalar("SELECT rel_path FROM subscription_files WHERE subscription_id = ?")
            .bind(&id)
            .fetch_all(&state.pool)
            .await?;

    let owned_tasks: Vec<String> =
        sqlx::query_scalar("SELECT id FROM tasks WHERE subscription_id = ?")
            .bind(&id)
            .fetch_all(&state.pool)
            .await?;

    for task_id in owned_tasks {
        let _ = state.runner.kill_task(&task_id).await;
        let _ = sqlx::query("DELETE FROM tasks WHERE id = ?")
            .bind(&task_id)
            .execute(&state.pool)
            .await;
        let _ = tokio::fs::remove_dir_all(state.config.logs_dir().join(&task_id)).await;
    }

    sqlx::query("DELETE FROM subscriptions WHERE id = ?")
        .bind(&id)
        .execute(&state.pool)
        .await?;

    for rel_path in tracked_files {
        remove_script_if_unreferenced(&state.pool, &state.config, &rel_path).await;
    }

    let repo_dir = state.config.repos_dir().join(&id);
    if repo_dir.exists() {
        let _ = tokio::fs::remove_dir_all(repo_dir).await;
    }
    state.scheduler.reload();
    Ok(Json(json!({ "deleted": id })))
}

pub async fn sync_subscription(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> AppResult<Json<SyncSubscriptionResponse>> {
    let sub: Subscription = sqlx::query_as("SELECT * FROM subscriptions WHERE id = ?")
        .bind(&id)
        .fetch_optional(&state.pool)
        .await?
        .ok_or_else(|| AppError::NotFound(format!("Subscription not found: {id}")))?;

    let synced_scripts = execute_subscription_sync(
        &state.pool,
        &state.config,
        &state.runner,
        &state.active_subs,
        &sub,
    )
    .await?;
    state.scheduler.reload();

    let updated: Subscription = sqlx::query_as("SELECT * FROM subscriptions WHERE id = ?")
        .bind(&id)
        .fetch_one(&state.pool)
        .await?;
    Ok(Json(SyncSubscriptionResponse {
        subscription: updated,
        synced_scripts,
    }))
}

/// Executes a subscription sync (Git repo or single file), updates subscription status/logs,
/// upserts matched scripts/tasks, and cleans up orphaned files/tasks from previous syncs.
/// Guarded atomically by `active_subs` so manual and scheduled triggers never overlap.
pub async fn execute_subscription_sync(
    pool: &SqlitePool,
    config: &Arc<AppConfig>,
    runner: &TaskRunner,
    active_subs: &Arc<DashMap<String, ()>>,
    sub: &Subscription,
) -> AppResult<Vec<String>> {
    validate_subscription_target(&sub.sub_type, &sub.url, &sub.branch, &sub.proxy_url)?;
    let _guard = try_acquire_sub_lock(active_subs, &sub.id)
        .ok_or_else(|| AppError::Conflict("该订阅正在同步中，请稍候再试".to_string()))?;

    let now = Utc::now().to_rfc3339();
    let _ = sqlx::query("UPDATE subscriptions SET status = 'syncing', updated_at = ? WHERE id = ?")
        .bind(&now)
        .bind(&sub.id)
        .execute(pool)
        .await;

    let result: AppResult<_> = async {
        let (synced_scripts, all_files, log_msg) = match sub.sub_type.as_str() {
            "repo" => sync_git_repo(pool, config, sub).await?,
            _ => sync_single_file(pool, config, sub).await?,
        };
        reconcile_subscription_artifacts(pool, config, runner, &sub.id, &all_files, &synced_scripts)
            .await?;

        // Precache only after manifests and supporting modules have reached their final paths.
        let tasks: Vec<(String, String, String)> = sqlx::query_as(
            "SELECT id, script_path, runtime FROM tasks WHERE subscription_id = ?",
        )
        .bind(&sub.id)
        .fetch_all(pool)
        .await?;
        for (id, path, runtime) in tasks {
            tokio::spawn(TaskRunner::precache_task(pool.clone(), Arc::clone(config), id, path, runtime));
        }
        Ok((synced_scripts, log_msg))
    }
    .await;

    let done_at = Utc::now().to_rfc3339();
    match result {
        Ok((synced_scripts, log_msg)) => {
            sqlx::query(
                "UPDATE subscriptions SET status = 'success', last_sync_at = ?, last_log = ?, updated_at = ? WHERE id = ?",
            )
            .bind(&done_at)
            .bind(&log_msg)
            .bind(&done_at)
            .bind(&sub.id)
            .execute(pool)
            .await?;
            Ok(synced_scripts)
        }
        Err(e) => {
            let err_msg = e.to_string();
            let _ = sqlx::query(
                "UPDATE subscriptions SET status = 'failed', last_sync_at = ?, last_log = ?, updated_at = ? WHERE id = ?",
            )
            .bind(&done_at)
            .bind(&err_msg)
            .bind(&done_at)
            .bind(&sub.id)
            .execute(pool)
            .await;
            Err(e)
        }
    }
}

fn apply_proxy(proxy_url: &str, target_url: &str) -> String {
    let p = proxy_url.trim();
    if p.is_empty() {
        return target_url.to_string();
    }
    let prefix = if p.ends_with('/') {
        p.to_string()
    } else {
        format!("{p}/")
    };
    format!("{prefix}{target_url}")
}

fn slugify(input: &str) -> String {
    let s: String = input
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = s.trim_matches('_');
    if trimmed.is_empty() {
        "sub".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Derive a Qinglong-compatible repository directory alias (`<owner>_<repo>[_<branch>]`),
/// e.g. `https://github.com/owner/demo-scripts.git` + branch `main` -> `owner_demo-scripts_main`.
pub(crate) fn repo_alias(url: &str, branch: &str, fallback_name: &str) -> String {
    let trimmed = url.trim().trim_end_matches('/');
    let without_git = trimmed
        .strip_suffix(".git")
        .or_else(|| trimmed.strip_suffix(".GIT"))
        .unwrap_or(trimmed);

    let path_part = if let Some((_, rest)) = without_git.split_once("://") {
        if without_git.starts_with("file://") {
            rest
        } else {
            rest.split_once('/').map(|(_, p)| p).unwrap_or("")
        }
    } else if let Some((_, path)) = without_git.split_once(':') {
        path
    } else {
        without_git
    };

    let segments: Vec<&str> = path_part.split('/').filter(|s| !s.is_empty()).collect();
    let base = if segments.len() >= 2 {
        let owner = slugify(segments[segments.len() - 2]);
        let repo = slugify(segments[segments.len() - 1]);
        format!("{owner}_{repo}")
    } else if segments.len() == 1 {
        slugify(segments[0])
    } else {
        slugify(fallback_name)
    };

    let br = branch.trim();
    if br.is_empty() {
        base
    } else {
        format!("{base}_{}", slugify(br))
    }
}

fn single_file_rel_path(sub: &Subscription) -> AppResult<String> {
    let filename = sub
        .url
        .split('?')
        .next()
        .unwrap_or(&sub.url)
        .rsplit('/')
        .next()
        .filter(|s| !s.is_empty() && s.contains('.'))
        .map(str::to_string)
        .unwrap_or_else(|| format!("{}.sh", slugify(&sub.name)));

    let short_id: String = sub
        .id
        .chars()
        .rev()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(8)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    // Use a stable ID-derived directory decoupled from mutable `sub.name` so renaming never recreates the task
    let dir_slug = if short_id.is_empty() {
        "sub".to_string()
    } else {
        format!("sub_{short_id}")
    };
    sanitize_script_path(&format!("subs/{dir_slug}/{filename}"))
}

async fn write_regular_file(abs: &Path, bytes: &[u8]) -> AppResult<()> {
    if let Some(parent) = abs.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    if let Ok(meta) = tokio::fs::symlink_metadata(abs).await {
        if meta.file_type().is_symlink() {
            tokio::fs::remove_file(abs).await?;
        }
    }
    tokio::fs::write(abs, bytes).await?;
    Ok(())
}

async fn remove_script_if_unreferenced(pool: &SqlitePool, config: &AppConfig, rel_path: &str) {
    let still_used: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM subscription_files WHERE rel_path = ?")
            .bind(rel_path)
            .fetch_one(pool)
            .await
            .unwrap_or(0);
    if still_used > 0 {
        return;
    }
    let manual_task_uses: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM tasks WHERE script_path = ? AND subscription_id IS NULL",
    )
    .bind(rel_path)
    .fetch_one(pool)
    .await
    .unwrap_or(0);
    if manual_task_uses > 0 {
        return;
    }
    let Ok(safe_rel) = normalize_existing_script_path(rel_path) else {
        return;
    };
    let scripts_dir = config.scripts_dir();
    let abs = scripts_dir.join(&safe_rel);
    if let Err(e) = tokio::fs::remove_file(&abs).await {
        if e.kind() != std::io::ErrorKind::NotFound {
            tracing::warn!(path = %abs.display(), error = %e, "Failed to remove orphaned subscription script");
            return;
        }
    }
    let mut cur = abs.parent();
    while let Some(dir) = cur {
        if dir == scripts_dir || !dir.starts_with(&scripts_dir) {
            break;
        }
        if tokio::fs::remove_dir(dir).await.is_err() {
            break;
        }
        cur = dir.parent();
    }
}

async fn reconcile_subscription_artifacts(
    pool: &SqlitePool,
    config: &AppConfig,
    runner: &TaskRunner,
    sub_id: &str,
    all_files: &[String],
    synced_tasks: &[String],
) -> AppResult<()> {
    let new_files: HashSet<&str> = all_files.iter().map(String::as_str).collect();
    let new_tasks: HashSet<&str> = synced_tasks.iter().map(String::as_str).collect();

    let prev_files: Vec<String> =
        sqlx::query_scalar("SELECT rel_path FROM subscription_files WHERE subscription_id = ?")
            .bind(sub_id)
            .fetch_all(pool)
            .await?;

    let mut tx = pool.begin().await?;
    sqlx::query("DELETE FROM subscription_files WHERE subscription_id = ?")
        .bind(sub_id)
        .execute(&mut *tx)
        .await?;
    for rel in &new_files {
        sqlx::query(
            "INSERT OR IGNORE INTO subscription_files (subscription_id, rel_path) VALUES (?, ?)",
        )
        .bind(sub_id)
        .bind(*rel)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;

    for old_rel in prev_files {
        if !new_files.contains(old_rel.as_str()) {
            remove_script_if_unreferenced(pool, config, &old_rel).await;
        }
    }

    let owned_tasks: Vec<(String, String)> =
        sqlx::query_as("SELECT id, script_path FROM tasks WHERE subscription_id = ?")
            .bind(sub_id)
            .fetch_all(pool)
            .await?;
    for (task_id, script_path) in owned_tasks {
        if !new_tasks.contains(script_path.as_str()) {
            let _ = runner.kill_task(&task_id).await;
            let _ = sqlx::query("DELETE FROM tasks WHERE id = ?")
                .bind(&task_id)
                .execute(pool)
                .await;
            let _ = tokio::fs::remove_dir_all(config.logs_dir().join(&task_id)).await;
        }
    }

    Ok(())
}

async fn sync_single_file(
    pool: &SqlitePool,
    config: &Arc<AppConfig>,
    sub: &Subscription,
) -> AppResult<(Vec<String>, Vec<String>, String)> {
    let fetch_url = apply_proxy(&sub.proxy_url, &sub.url);
    let mut resp = crate::core::notify::shared_http_client()
        .get(&fetch_url)
        .timeout(Duration::from_secs(30))
        .send()
        .await
        .map_err(|e| AppError::Internal(format!("拉取远程脚本失败: {e}")))?;

    if !resp.status().is_success() {
        return Err(AppError::Internal(format!(
            "拉取远程脚本返回 HTTP {}",
            resp.status()
        )));
    }

    if let Some(len) = resp.content_length() {
        if len > MAX_SINGLE_FILE_BYTES as u64 {
            return Err(AppError::BadRequest(format!(
                "远程脚本体积超过上限（最大 {} MiB）",
                MAX_SINGLE_FILE_BYTES / (1024 * 1024)
            )));
        }
    }

    let initial_cap = resp
        .content_length()
        .map(|l| (l as usize).min(MAX_SINGLE_FILE_BYTES))
        .unwrap_or(0);
    let mut buf = Vec::with_capacity(initial_cap);
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| AppError::Internal(format!("读取响应失败: {e}")))?
    {
        if buf.len().saturating_add(chunk.len()) > MAX_SINGLE_FILE_BYTES {
            return Err(AppError::BadRequest(format!(
                "远程脚本体积超过上限（最大 {} MiB）",
                MAX_SINGLE_FILE_BYTES / (1024 * 1024)
            )));
        }
        buf.extend_from_slice(&chunk);
    }

    let content = String::from_utf8(buf)
        .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned());
    let rel_path = single_file_rel_path(sub)?;
    if !upsert_synced_script(pool, config, &sub.id, &rel_path, &content).await? {
        let log = format!("跳过单文件脚本 {rel_path}：该路径已被手动任务占用");
        return Ok((Vec::new(), Vec::new(), log));
    }

    let log = format!("成功拉取单文件脚本 -> {rel_path} ({} 字节)", content.len());
    Ok((vec![rel_path.clone()], vec![rel_path], log))
}

const GIT_TIMEOUT_SECS: u64 = 120;

async fn run_git_checked(args: &[&str], context: &str) -> AppResult<()> {
    let mut cmd = Command::new("git");
    // Disable symlink materialization across clone, fetch, and reset operations
    cmd.args(["-c", "core.symlinks=false"])
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .kill_on_drop(true);

    let output = tokio::time::timeout(Duration::from_secs(GIT_TIMEOUT_SECS), cmd.output())
        .await
        .map_err(|_| {
            AppError::Internal(format!(
                "{context} 超时（超过 {GIT_TIMEOUT_SECS}s，已强制终止）"
            ))
        })?
        .map_err(|e| AppError::Internal(format!("执行 {context} 失败（确认已安装 git）: {e}")))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(AppError::Internal(format!("{context} 失败: {stderr}")));
    }
    Ok(())
}

async fn sync_git_repo(
    pool: &SqlitePool,
    config: &Arc<AppConfig>,
    sub: &Subscription,
) -> AppResult<(Vec<String>, Vec<String>, String)> {
    let clone_url = apply_proxy(&sub.proxy_url, &sub.url);
    let repo_dir = config.repos_dir().join(&sub.id);
    tokio::fs::create_dir_all(config.repos_dir()).await?;
    let repo_dir_str = repo_dir.to_string_lossy().to_string();

    if repo_dir.join(".git").exists() {
        run_git_checked(
            &["-C", &repo_dir_str, "config", "core.symlinks", "false"],
            "git config",
        )
        .await?;
        run_git_checked(
            &["-C", &repo_dir_str, "remote", "set-url", "origin", "--", &clone_url],
            "git remote set-url",
        )
        .await?;

        let fetch_ref = if sub.branch.trim().is_empty() {
            "HEAD"
        } else {
            sub.branch.trim()
        };
        run_git_checked(
            &["-C", &repo_dir_str, "fetch", "--depth", "1", "origin", "--", fetch_ref],
            "git fetch",
        )
        .await?;
        run_git_checked(
            &["-C", &repo_dir_str, "reset", "--hard", "FETCH_HEAD"],
            "git reset",
        )
        .await?;
        let _ = run_git_checked(&["-C", &repo_dir_str, "clean", "-fd"], "git clean").await;
    } else {
        let mut clone_args: Vec<&str> = vec!["clone", "--depth", "1"];
        if !sub.branch.trim().is_empty() {
            clone_args.push("-b");
            clone_args.push(sub.branch.trim());
        }
        clone_args.push("--");
        clone_args.push(&clone_url);
        clone_args.push(&repo_dir_str);
        run_git_checked(&clone_args, "git clone").await?;
    }

    sync_repo_worktree(pool, config, sub, &repo_dir).await
}

pub(crate) async fn sync_repo_worktree(
    pool: &SqlitePool,
    config: &Arc<AppConfig>,
    sub: &Subscription,
    repo_dir: &Path,
) -> AppResult<(Vec<String>, Vec<String>, String)> {
    let wl = if sub.whitelist.is_empty() {
        None
    } else {
        Some(
            Regex::new(&sub.whitelist)
                .map_err(|e| AppError::BadRequest(format!("白名单正则无效: {e}")))?,
        )
    };
    let bl = if sub.blacklist.is_empty() {
        None
    } else {
        Some(
            Regex::new(&sub.blacklist)
                .map_err(|e| AppError::BadRequest(format!("黑名单正则无效: {e}")))?,
        )
    };

    let alias = repo_alias(&sub.url, &sub.branch, &sub.name);
    let mut synced_tasks = Vec::new();
    let mut all_files = Vec::new();
    let mut skipped_conflicts = Vec::new();
    let mut stack = vec![repo_dir.to_path_buf()];

    while let Some(dir) = stack.pop() {
        let mut rd = tokio::fs::read_dir(&dir).await?;
        while let Some(entry) = rd.next_entry().await? {
            let p = entry.path();
            let fname = entry.file_name().to_string_lossy().to_string();
            if fname.starts_with('.') || fname == "node_modules" {
                continue;
            }
            let ft = entry.file_type().await?;
            if ft.is_symlink() {
                tracing::warn!(path = %p.display(), "Skipping symlink inside subscription repository");
                continue;
            }
            if ft.is_dir() {
                stack.push(p);
                continue;
            }
            if !ft.is_file() {
                continue;
            }
            let ext = p
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            let is_runnable = matches!(
                ext.as_str(),
                "ts" | "tsx" | "mts" | "js" | "jsx" | "mjs" | "cjs" | "sh" | "bash"
            );
            let is_support_file = is_runnable || ext == "json";
            if !is_support_file {
                continue;
            }
            let rel_in_repo = p
                .strip_prefix(repo_dir)
                .unwrap_or(&p)
                .to_string_lossy()
                .replace('\\', "/");

            if let Some(ref re) = bl {
                if re.is_match(&rel_in_repo) {
                    continue;
                }
            }

            let link_meta = tokio::fs::symlink_metadata(&p).await?;
            if link_meta.file_type().is_symlink() || !link_meta.file_type().is_file() {
                continue;
            }

            let target_rel = sanitize_script_path(&format!("{alias}/{rel_in_repo}"))?;
            let matches_whitelist = is_runnable
                && match wl {
                    Some(ref re) => re.is_match(&rel_in_repo),
                    None => true,
                };

            if matches_whitelist {
                let content = tokio::fs::read_to_string(&p).await.map_err(|e| {
                    AppError::Internal(format!("读取订阅脚本 {rel_in_repo} 失败: {e}"))
                })?;
                if upsert_synced_script(pool, config, &sub.id, &target_rel, &content).await? {
                    synced_tasks.push(target_rel.clone());
                    all_files.push(target_rel);
                } else {
                    skipped_conflicts.push(target_rel);
                }
            } else if is_owned_by_manual_task(pool, &target_rel).await? {
                skipped_conflicts.push(target_rel);
            } else {
                let bytes = tokio::fs::read(&p).await?;
                // Copy supporting modules / config files (e.g. src/core/*.ts, package.json)
                // without creating scheduled tasks for them.
                let abs = config.scripts_dir().join(&target_rel);
                write_regular_file(&abs, &bytes).await?;
                all_files.push(target_rel);
            }
        }
    }

    let mut log = format!(
        "Git 仓库同步完成（目录 {alias}/）：同步 {} 个文件，更新 {} 个定时任务",
        all_files.len(),
        synced_tasks.len()
    );
    if !skipped_conflicts.is_empty() {
        log.push_str(&format!(
            "；跳过 {} 个与手动任务冲突的路径：{}",
            skipped_conflicts.len(),
            skipped_conflicts.join(", ")
        ));
    }
    Ok((synced_tasks, all_files, log))
}

async fn is_owned_by_manual_task(pool: &SqlitePool, rel_path: &str) -> AppResult<bool> {
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM tasks WHERE script_path = ? AND subscription_id IS NULL",
    )
    .bind(rel_path)
    .fetch_one(pool)
    .await?;
    Ok(count > 0)
}

async fn upsert_synced_script(
    pool: &SqlitePool,
    config: &Arc<AppConfig>,
    subscription_id: &str,
    rel_path: &str,
    content: &str,
) -> AppResult<bool> {
    if is_owned_by_manual_task(pool, rel_path).await? {
        tracing::warn!(path = rel_path, "Skipping subscription write because path belongs to a manual task");
        return Ok(false);
    }

    let abs = config.scripts_dir().join(rel_path);
    write_regular_file(&abs, content.as_bytes()).await?;

    let metadata = parse_script_metadata(content);
    let runtime = detect_runtime(rel_path);
    let default_name = Path::new(rel_path)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(rel_path)
        .to_string();
    let insert_name = metadata.name.clone().unwrap_or(default_name);
    let insert_timeout = match metadata.timeout_secs {
        Some(t) => t,
        None => resolve_default_timeout(pool).await,
    };
    let id = uuid::Uuid::now_v7().to_string();
    let now = Utc::now().to_rfc3339();

    sqlx::query(
        "INSERT INTO tasks (id, name, script_path, runtime, cron_expr, enabled, subscription_id, cron_locked, timeout_secs, precache_status, created_at, updated_at)
         VALUES (?, ?, ?, ?, ?, 1, ?, 0, ?, 'idle', ?, ?)
         ON CONFLICT(script_path) DO UPDATE SET
             runtime = excluded.runtime,
             subscription_id = CASE WHEN tasks.subscription_id IS NULL THEN NULL ELSE excluded.subscription_id END,
             name = CASE WHEN tasks.subscription_id IS NULL OR tasks.cron_locked = 1 THEN tasks.name ELSE COALESCE(?, tasks.name) END,
             cron_expr = CASE WHEN tasks.subscription_id IS NULL OR tasks.cron_locked = 1 THEN tasks.cron_expr ELSE COALESCE(?, tasks.cron_expr) END,
             timeout_secs = CASE WHEN tasks.subscription_id IS NULL OR tasks.cron_locked = 1 THEN tasks.timeout_secs ELSE COALESCE(?, tasks.timeout_secs) END,
             updated_at = excluded.updated_at",
    )
    .bind(&id)
    .bind(&insert_name)
    .bind(rel_path)
    .bind(&runtime)
    .bind(&metadata.cron)
    .bind(subscription_id)
    .bind(insert_timeout)
    .bind(&now)
    .bind(&now)
    .bind(&metadata.name)
    .bind(&metadata.cron)
    .bind(metadata.timeout_secs)
    .execute(pool)
    .await?;

    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::repo_alias;

    #[test]
    fn repo_alias_matches_qinglong_convention() {
        assert_eq!(
            repo_alias("https://github.com/owner/demo-scripts.git", "main", "demo-scripts"),
            "owner_demo-scripts_main"
        );
        assert_eq!(
            repo_alias("https://github.com/owner/demo-scripts", "", "demo-scripts"),
            "owner_demo-scripts"
        );
        assert_eq!(
            repo_alias("git@github.com:owner/demo-scripts.git", "dev", "demo-scripts"),
            "owner_demo-scripts_dev"
        );
        assert_eq!(
            repo_alias("https://example.com/solo.git", "", "fallback"),
            "solo"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn sync_repo_worktree_skips_symlinks() {
        use super::sync_repo_worktree;
        use crate::config::AppConfig;
        use crate::db::init_db;
        use crate::models::Subscription;
        use std::os::unix::fs::symlink;
        use std::sync::Arc;

        let tmp = tempfile::tempdir().unwrap();
        let secret_file = tmp.path().join("host_secret.txt");
        tokio::fs::write(&secret_file, "TOP_SECRET_VALUE").await.unwrap();

        let repo_dir = tmp.path().join("repo");
        tokio::fs::create_dir_all(&repo_dir).await.unwrap();
        tokio::fs::write(repo_dir.join("safe.sh"), "#!/usr/bin/env bash\necho safe\n")
            .await
            .unwrap();
        symlink(&secret_file, repo_dir.join("leak.ts")).unwrap();
        symlink(&secret_file, repo_dir.join("leak.json")).unwrap();

        let data_dir = tmp.path().join("data");
        let config = Arc::new(AppConfig {
            host: "127.0.0.1".to_string(),
            port: 5700,
            data_dir: data_dir.clone(),
            jwt_secret: Some("unit-test-secret".to_string()),
            bun_cache_dir: Some(tmp.path().join("bun_cache")),
            notify_internal_token: "tok".to_string(),
            base_loopback_url: "http://127.0.0.1:5700".to_string(),
            cors_origins: Vec::new(),
            trusted_proxies: Vec::new(),
        });
        let pool = init_db(&config.db_path()).await.unwrap();
        let now = chrono::Utc::now().to_rfc3339();
        let sub = Subscription {
            id: "sub-symlink-test".to_string(),
            name: "demo".to_string(),
            url: "https://example.com/owner/demo.git".to_string(),
            sub_type: "repo".to_string(),
            branch: "main".to_string(),
            whitelist: String::new(),
            blacklist: String::new(),
            proxy_url: String::new(),
            cron_expr: None,
            enabled: 1,
            status: "idle".to_string(),
            last_sync_at: None,
            last_log: String::new(),
            created_at: now.clone(),
            updated_at: now,
        };
        sqlx::query(
            "INSERT INTO subscriptions (id, name, url, sub_type, branch, whitelist, blacklist, proxy_url, enabled, status, last_log, created_at, updated_at)
             VALUES (?, ?, ?, 'repo', 'main', '', '', '', 1, 'idle', '', ?, ?)",
        )
        .bind(&sub.id)
        .bind(&sub.name)
        .bind(&sub.url)
        .bind(&sub.created_at)
        .bind(&sub.updated_at)
        .execute(&pool)
        .await
        .unwrap();

        let (tasks, files, _) = sync_repo_worktree(&pool, &config, &sub, &repo_dir)
            .await
            .unwrap();
        assert_eq!(tasks, vec!["owner_demo_main/safe.sh"]);
        assert_eq!(files, vec!["owner_demo_main/safe.sh"]);
        assert!(!config.scripts_dir().join("owner_demo_main/leak.ts").exists());
        assert!(!config.scripts_dir().join("owner_demo_main/leak.json").exists());

        // Pre-existing manual task (subscription_id IS NULL) must not be hijacked or overwritten on disk
        let manual_disk_path = config.scripts_dir().join("owner_demo_main/manual.sh");
        tokio::fs::write(&manual_disk_path, "#!/usr/bin/env bash\necho keep_manual\n")
            .await
            .unwrap();
        tokio::fs::write(repo_dir.join("manual.sh"), "#!/usr/bin/env bash\n# cron: 0 1 * * *\n# new Env('Upstream')\necho up\n")
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO tasks (id, name, script_path, runtime, cron_expr, enabled, subscription_id, cron_locked, timeout_secs, precache_status, created_at, updated_at)
             VALUES ('manual-id', 'MyManual', 'owner_demo_main/manual.sh', 'shell', '0 12 * * *', 1, NULL, 0, 300, 'idle', ?, ?)",
        )
        .bind(&sub.created_at)
        .bind(&sub.updated_at)
        .execute(&pool)
        .await
        .unwrap();

        let (_, _, sync_log) = sync_repo_worktree(&pool, &config, &sub, &repo_dir)
            .await
            .unwrap();
        let row: (Option<String>, String, Option<String>) = sqlx::query_as(
            "SELECT subscription_id, name, cron_expr FROM tasks WHERE id = 'manual-id'",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(row, (None, "MyManual".to_string(), Some("0 12 * * *".to_string())));
        let disk_after = tokio::fs::read_to_string(&manual_disk_path).await.unwrap();
        assert!(disk_after.contains("keep_manual"), "manual script overwritten: {disk_after}");
        assert!(sync_log.contains("owner_demo_main/manual.sh"), "expected conflict log, got: {sync_log}");

        tokio::fs::write(repo_dir.join("safe.sh"), [0xff]).await.unwrap();
        let err = sync_repo_worktree(&pool, &config, &sub, &repo_dir).await.unwrap_err();
        assert!(err.to_string().contains("safe.sh"));
    }
}
