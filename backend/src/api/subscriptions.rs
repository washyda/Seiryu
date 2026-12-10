use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use axum::{
    Json,
    extract::{Path as AxumPath, State},
};
use chrono::Utc;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::SqlitePool;
use tokio::process::Command;

use crate::AppState;
use crate::api::system::resolve_default_timeout;
use crate::config::AppConfig;
use crate::core::parser::{normalize_cron_expr, parse_script_metadata, sanitize_script_path};
use crate::core::runner::TaskRunner;
use crate::core::runtime::detect_runtime;
use crate::error::{AppError, AppResult};
use crate::models::{Subscription, Task};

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

    let name = req.name.unwrap_or(existing.name);
    let url = req.url.unwrap_or(existing.url);
    let sub_type = req.sub_type.unwrap_or(existing.sub_type);
    if !matches!(sub_type.as_str(), "file" | "repo") {
        return Err(AppError::BadRequest("Invalid sub_type".to_string()));
    }
    let branch = req.branch.unwrap_or(existing.branch);
    let whitelist = req.whitelist.unwrap_or(existing.whitelist);
    let blacklist = req.blacklist.unwrap_or(existing.blacklist);
    let proxy_url = req.proxy_url.unwrap_or(existing.proxy_url);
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
    let res = sqlx::query("DELETE FROM subscriptions WHERE id = ?")
        .bind(&id)
        .execute(&state.pool)
        .await?;
    if res.rows_affected() == 0 {
        return Err(AppError::NotFound(format!("Subscription not found: {id}")));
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

    let synced_scripts = execute_subscription_sync(&state.pool, &state.config, &sub).await?;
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
/// and upserts matched scripts/tasks. Shared by manual API sync and CronScheduler.
pub async fn execute_subscription_sync(
    pool: &SqlitePool,
    config: &Arc<AppConfig>,
    sub: &Subscription,
) -> AppResult<Vec<String>> {
    validate_subscription_target(&sub.sub_type, &sub.url, &sub.branch, &sub.proxy_url)?;
    let now = Utc::now().to_rfc3339();
    let _ = sqlx::query("UPDATE subscriptions SET status = 'syncing', updated_at = ? WHERE id = ?")
        .bind(&now)
        .bind(&sub.id)
        .execute(pool)
        .await;

    let result = match sub.sub_type.as_str() {
        "repo" => sync_git_repo(pool, config, sub).await,
        _ => sync_single_file(pool, config, sub).await,
    };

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

async fn sync_single_file(
    pool: &SqlitePool,
    config: &Arc<AppConfig>,
    sub: &Subscription,
) -> AppResult<(Vec<String>, String)> {
    let fetch_url = apply_proxy(&sub.proxy_url, &sub.url);
    let resp = crate::core::notify::shared_http_client()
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

    let content = resp
        .text()
        .await
        .map_err(|e| AppError::Internal(format!("读取响应失败: {e}")))?;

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

    let rel_path = sanitize_script_path(&format!("subs/{filename}"))?;
    upsert_synced_script(pool, config, &rel_path, &content).await?;

    let log = format!("成功拉取单文件脚本 -> {rel_path} ({} 字节)", content.len());
    Ok((vec![rel_path], log))
}

const GIT_TIMEOUT_SECS: u64 = 120;

async fn run_git_checked(args: &[&str], context: &str) -> AppResult<()> {
    let mut cmd = Command::new("git");
    cmd.args(args)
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
) -> AppResult<(Vec<String>, String)> {
    let clone_url = apply_proxy(&sub.proxy_url, &sub.url);
    let repo_dir = config.repos_dir().join(&sub.id);
    tokio::fs::create_dir_all(config.repos_dir()).await?;
    let repo_dir_str = repo_dir.to_string_lossy().to_string();

    if repo_dir.join(".git").exists() {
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
    let mut synced_files = 0usize;
    let mut stack = vec![repo_dir.clone()];

    while let Some(dir) = stack.pop() {
        let Ok(mut rd) = tokio::fs::read_dir(&dir).await else {
            continue;
        };
        while let Ok(Some(entry)) = rd.next_entry().await {
            let p = entry.path();
            let fname = entry.file_name().to_string_lossy().to_string();
            if fname.starts_with('.') || fname == "node_modules" {
                continue;
            }
            let Ok(meta) = entry.metadata().await else {
                continue;
            };
            if meta.is_dir() {
                stack.push(p);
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
                .strip_prefix(&repo_dir)
                .unwrap_or(&p)
                .to_string_lossy()
                .replace('\\', "/");

            if let Some(ref re) = bl {
                if re.is_match(&rel_in_repo) {
                    continue;
                }
            }

            let target_rel = sanitize_script_path(&format!("{alias}/{rel_in_repo}"))?;
            let matches_whitelist = is_runnable
                && match wl {
                    Some(ref re) => re.is_match(&rel_in_repo),
                    None => true,
                };

            if matches_whitelist {
                if let Ok(content) = tokio::fs::read_to_string(&p).await {
                    upsert_synced_script(pool, config, &target_rel, &content).await?;
                    synced_tasks.push(target_rel);
                    synced_files += 1;
                }
            } else if let Ok(bytes) = tokio::fs::read(&p).await {
                // Copy supporting modules / config files (e.g. src/core/*.ts, package.json)
                // without creating scheduled tasks for them.
                let abs = config.scripts_dir().join(&target_rel);
                if let Some(parent) = abs.parent() {
                    tokio::fs::create_dir_all(parent).await?;
                }
                tokio::fs::write(&abs, &bytes).await?;
                synced_files += 1;
            }
        }
    }

    let log = format!(
        "Git 仓库同步完成（目录 {alias}/）：同步 {synced_files} 个文件，更新 {} 个定时任务",
        synced_tasks.len()
    );
    Ok((synced_tasks, log))
}

async fn upsert_synced_script(
    pool: &SqlitePool,
    config: &Arc<AppConfig>,
    rel_path: &str,
    content: &str,
) -> AppResult<()> {
    let abs = config.scripts_dir().join(rel_path);
    if let Some(parent) = abs.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    tokio::fs::write(&abs, content.as_bytes()).await?;

    let metadata = parse_script_metadata(content);
    let runtime = detect_runtime(rel_path);
    let default_name = Path::new(rel_path)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(rel_path)
        .to_string();
    let now = Utc::now().to_rfc3339();

    let existing: Option<Task> = sqlx::query_as("SELECT * FROM tasks WHERE script_path = ?")
        .bind(rel_path)
        .fetch_optional(pool)
        .await?;

    let task_id = match existing {
        Some(old) => {
            let name = metadata.name.unwrap_or(old.name);
            let cron_expr = metadata.cron.or(old.cron_expr);
            let timeout_secs = metadata.timeout_secs.unwrap_or(old.timeout_secs);
            sqlx::query(
                "UPDATE tasks SET name = ?, runtime = ?, cron_expr = ?, timeout_secs = ?, updated_at = ? WHERE id = ?",
            )
            .bind(&name)
            .bind(&runtime)
            .bind(&cron_expr)
            .bind(timeout_secs)
            .bind(&now)
            .bind(&old.id)
            .execute(pool)
            .await?;
            old.id
        }
        None => {
            let id = uuid::Uuid::now_v7().to_string();
            let name = metadata.name.unwrap_or(default_name);
            let timeout_secs = match metadata.timeout_secs {
                Some(t) => t,
                None => resolve_default_timeout(pool).await,
            };
            sqlx::query(
                "INSERT INTO tasks (id, name, script_path, runtime, cron_expr, enabled, timeout_secs, precache_status, created_at, updated_at)
                 VALUES (?, ?, ?, ?, ?, 1, ?, 'idle', ?, ?)",
            )
            .bind(&id)
            .bind(&name)
            .bind(rel_path)
            .bind(&runtime)
            .bind(&metadata.cron)
            .bind(timeout_secs)
            .bind(&now)
            .bind(&now)
            .execute(pool)
            .await?;
            id
        }
    };

    let pool_clone = pool.clone();
    let cfg = Arc::clone(config);
    let sp = rel_path.to_string();
    tokio::spawn(async move {
        let _ = TaskRunner::precache_task(pool_clone, cfg, task_id, sp, runtime).await;
    });

    Ok(())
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
}
