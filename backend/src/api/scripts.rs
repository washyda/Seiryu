use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use axum::{
    Json,
    extract::{Query, State},
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::AppState;
use crate::api::system::resolve_default_timeout;
use crate::core::parser::{ScriptMetadata, normalize_existing_script_path, parse_script_metadata, sanitize_script_path};
use crate::core::runner::TaskRunner;
use crate::core::runtime::detect_runtime;
use crate::error::{AppError, AppResult};
use crate::models::{ScriptEntry, Task};

#[derive(Deserialize)]
pub struct ScriptPathQuery {
    pub path: String,
}

#[derive(Serialize)]
pub struct ScriptContentResponse {
    pub path: String,
    pub content: String,
    pub metadata: ScriptMetadata,
    pub runtime: String,
    pub task: Option<Task>,
}

#[derive(Deserialize)]
pub struct SaveScriptRequest {
    pub path: String,
    pub content: String,
    #[serde(default)]
    pub runtime: Option<String>,
    #[serde(default)]
    pub create_task: Option<bool>,
    #[serde(default)]
    pub create_only: bool,
}

#[derive(Serialize)]
pub struct SaveScriptResponse {
    pub path: String,
    pub metadata: ScriptMetadata,
    pub task: Option<Task>,
    pub precache_triggered: bool,
}

#[derive(Deserialize)]
pub struct PrecacheRequest {
    pub path: String,
}

#[derive(Deserialize)]
pub struct RenameScriptRequest {
    pub from: String,
    pub to: String,
}

pub async fn list_scripts(State(state): State<AppState>) -> AppResult<Json<Vec<ScriptEntry>>> {
    let scripts_root = state.config.scripts_dir();
    tokio::fs::create_dir_all(&scripts_root).await?;

    let tasks: Vec<Task> = sqlx::query_as("SELECT * FROM tasks")
        .fetch_all(&state.pool)
        .await?;
    let task_map: HashMap<String, Task> = tasks
        .into_iter()
        .map(|t| (t.script_path.clone(), t))
        .collect();

    let root_clone = scripts_root.clone();

    let files = tokio::task::spawn_blocking(move || collect_script_files(&root_clone))
        .await
        .map_err(|e| AppError::Internal(format!("Script scan error: {e}")))?;

    let mut entries = Vec::with_capacity(files.len());
    for (rel_path, size_bytes, modified_at) in files {
        let name = Path::new(&rel_path)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(&rel_path)
            .to_string();
        let task = task_map.get(&rel_path);
        let runtime = task
            .map(|t| t.runtime.clone())
            .unwrap_or_else(|| detect_runtime(&rel_path));

        entries.push(ScriptEntry {
            path: rel_path,
            name,
            size_bytes,
            modified_at,
            runtime,
            task_id: task.map(|t| t.id.clone()),
            cron_expr: task.and_then(|t| t.cron_expr.clone()),
            enabled: task.map(|t| t.enabled != 0),
            precache_status: task.map(|t| t.precache_status.clone()),
        });
    }

    entries.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(Json(entries))
}

pub async fn get_script_content(
    State(state): State<AppState>,
    Query(query): Query<ScriptPathQuery>,
) -> AppResult<Json<ScriptContentResponse>> {
    let rel = normalize_existing_script_path(&query.path)?;
    let abs = state.config.scripts_dir().join(&rel);
    if !abs.exists() {
        return Err(AppError::NotFound(format!("Script not found: {rel}")));
    }

    let content = tokio::fs::read_to_string(&abs).await?;
    let metadata = parse_script_metadata(&content);
    let task: Option<Task> = sqlx::query_as("SELECT * FROM tasks WHERE script_path = ?")
        .bind(&rel)
        .fetch_optional(&state.pool)
        .await?;

    let runtime = task
        .as_ref()
        .map(|t| t.runtime.clone())
        .unwrap_or_else(|| detect_runtime(&rel));

    Ok(Json(ScriptContentResponse {
        path: rel,
        content,
        metadata,
        runtime,
        task,
    }))
}

pub async fn save_script(
    State(state): State<AppState>,
    Json(req): Json<SaveScriptRequest>,
) -> AppResult<Json<SaveScriptResponse>> {
    let rel = sanitize_script_path(&req.path)?;
    let abs = state.config.scripts_dir().join(&rel);
    let mut tx = state.pool.begin_with("BEGIN IMMEDIATE").await?;
    let existed_before = abs.try_exists()?;
    if req.create_only && existed_before {
        return Err(AppError::Conflict(format!("脚本路径已存在: {rel}")));
    }

    let metadata = parse_script_metadata(&req.content);
    let runtime = req
        .runtime
        .filter(|r| matches!(r.as_str(), "bun" | "shell"))
        .unwrap_or_else(|| detect_runtime(&rel));

    let default_name = Path::new(&rel)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(&rel)
        .to_string();

    let is_runnable_ext = Path::new(&rel)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| {
            matches!(
                e.to_ascii_lowercase().as_str(),
                "ts" | "tsx" | "mts" | "js" | "jsx" | "mjs" | "cjs" | "sh" | "bash"
            )
        })
        .unwrap_or(false);

    let now = Utc::now().to_rfc3339();
    let existing: Option<Task> = sqlx::query_as("SELECT * FROM tasks WHERE script_path = ?")
        .bind(&rel)
        .fetch_optional(&mut *tx)
        .await?;

    if req.create_only && existing.is_some() {
        return Err(AppError::Conflict(format!("脚本路径已有关联任务: {rel}")));
    }
    let task: Option<Task> = match existing {
        Some(old) => {
            let (name, cron_expr, timeout_secs) = if old.cron_locked != 0 {
                (old.name, old.cron_expr, old.timeout_secs)
            } else {
                (
                    metadata.name.clone().unwrap_or(old.name),
                    metadata.cron.clone().or(old.cron_expr),
                    metadata.timeout_secs.unwrap_or(old.timeout_secs),
                )
            };

            sqlx::query(
                "UPDATE tasks SET name = ?, runtime = ?, cron_expr = ?, timeout_secs = ?, updated_at = ? WHERE id = ?",
            )
            .bind(&name)
            .bind(&runtime)
            .bind(&cron_expr)
            .bind(timeout_secs)
            .bind(&now)
            .bind(&old.id)
            .execute(&mut *tx)
            .await?;

            Some(
                sqlx::query_as::<_, Task>("SELECT * FROM tasks WHERE id = ?")
                    .bind(&old.id)
                    .fetch_one(&mut *tx)
                    .await?,
            )
        }
        None => {
            let has_header = metadata.cron.is_some()
                || metadata.name.is_some()
                || metadata.timeout_secs.is_some();
            let should_create = match req.create_task {
                Some(flag) => flag,
                None => is_runnable_ext && (has_header || !existed_before),
            };

            if should_create {
                let id = uuid::Uuid::now_v7().to_string();
                let name = metadata.name.clone().unwrap_or(default_name);
                let timeout_secs = match metadata.timeout_secs {
                    Some(t) => t,
                    None => resolve_default_timeout(&mut *tx).await,
                };

                sqlx::query(
                    "INSERT INTO tasks (id, name, script_path, runtime, cron_expr, enabled, timeout_secs, precache_status, created_at, updated_at)
                     VALUES (?, ?, ?, ?, ?, 1, ?, 'idle', ?, ?)",
                )
                .bind(&id)
                .bind(&name)
                .bind(&rel)
                .bind(&runtime)
                .bind(&metadata.cron)
                .bind(timeout_secs)
                .bind(&now)
                .bind(&now)
                .execute(&mut *tx)
                .await?;

                Some(
                    sqlx::query_as::<_, Task>("SELECT * FROM tasks WHERE id = ?")
                        .bind(&id)
                        .fetch_one(&mut *tx)
                        .await?,
                )
            } else {
                None
            }
        }
    };

    if let Some(parent) = abs.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    if req.create_only {
        use tokio::io::AsyncWriteExt;

        let mut file = tokio::fs::File::create_new(&abs).await.map_err(|e| {
            if e.kind() == std::io::ErrorKind::AlreadyExists {
                AppError::Conflict(format!("脚本路径已存在: {rel}"))
            } else {
                e.into()
            }
        })?;
        let write = async {
            file.write_all(req.content.as_bytes()).await?;
            file.flush().await
        }.await;
        if let Err(error) = write {
            drop(file);
            let _ = tokio::fs::remove_file(&abs).await;
            return Err(error.into());
        }
    } else {
        tokio::fs::write(&abs, req.content.as_bytes()).await?;
    }
    if let Err(error) = tx.commit().await {
        if req.create_only {
            let _ = tokio::fs::remove_file(&abs).await;
        }
        return Err(error.into());
    }

    let mut precache_triggered = false;
    if let Some(ref t) = task {
        // Hot-reload scheduler immediately
        state.scheduler.reload();

        // Trigger asynchronous background dependency pre-caching (Bun)
        precache_triggered = t.runtime == "bun";
        let pool = state.pool.clone();
        let cfg = Arc::clone(&state.config);
        let task_id = t.id.clone();
        let script_path = t.script_path.clone();
        let rt = t.runtime.clone();
        tokio::spawn(async move {
            let _ = TaskRunner::precache_task(pool, cfg, task_id, script_path, rt).await;
        });
    }

    Ok(Json(SaveScriptResponse {
        path: rel,
        metadata,
        task,
        precache_triggered,
    }))
}

pub async fn delete_script(
    State(state): State<AppState>,
    Query(query): Query<ScriptPathQuery>,
) -> AppResult<Json<serde_json::Value>> {
    let rel = normalize_existing_script_path(&query.path)?;
    let path = rel.clone();
    tokio::spawn(async move {
        let id = super::subscriptions::delete_script_file(&state.pool, &state.config, path).await?;
        if let Some(id) = id {
            state.runner.kill_task(&id).await?;
            let _ = tokio::fs::remove_dir_all(state.config.logs_dir().join(id)).await;
        }
        state.scheduler.reload();
        Ok::<_, AppError>(())
    }).await.map_err(|e| AppError::Internal(e.to_string()))??;

    Ok(Json(serde_json::json!({ "deleted": rel })))
}

pub async fn precache_script(
    State(state): State<AppState>,
    Json(req): Json<PrecacheRequest>,
) -> AppResult<Json<serde_json::Value>> {
    let rel = normalize_existing_script_path(&req.path)?;
    let task: Task = sqlx::query_as("SELECT * FROM tasks WHERE script_path = ?")
        .bind(&rel)
        .fetch_optional(&state.pool)
        .await?
        .ok_or_else(|| AppError::NotFound(format!("Task not found for script: {rel}")))?;

    let pool = state.pool.clone();
    let cfg = Arc::clone(&state.config);
    let task_id = task.id.clone();
    let rt = task.runtime.clone();
    tokio::spawn(async move {
        let _ = TaskRunner::precache_task(pool, cfg, task_id, rel, rt).await;
    });

    Ok(Json(serde_json::json!({ "triggered": true })))
}

pub async fn rename_script(
    State(state): State<AppState>,
    Json(req): Json<RenameScriptRequest>,
) -> AppResult<Json<serde_json::Value>> {
    let from_rel = normalize_existing_script_path(&req.from)?;
    let to_rel = sanitize_script_path(&req.to)?;
    let from_abs = state.config.scripts_dir().join(&from_rel);
    let to_abs = state.config.scripts_dir().join(&to_rel);

    let mut tx = state.pool.begin_with("BEGIN IMMEDIATE").await?;
    if !from_abs.is_file() {
        return Err(AppError::NotFound(format!("Script not found: {from_rel}")));
    }
    let reserved: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM tasks WHERE script_path = ?)
             OR EXISTS(SELECT 1 FROM subscription_files WHERE rel_path = ?)",
    )
    .bind(&to_rel)
    .bind(&to_rel)
    .fetch_one(&mut *tx)
    .await?;
    if reserved || to_abs.symlink_metadata().is_ok() {
        return Err(AppError::Conflict(format!("Target already exists: {to_rel}")));
    }

    sqlx::query(
        "UPDATE tasks SET script_path = ?, runtime = ?, subscription_id = NULL, cron_locked = 1, updated_at = ? WHERE script_path = ?",
    )
    .bind(&to_rel)
    .bind(detect_runtime(&to_rel))
    .bind(Utc::now().to_rfc3339())
    .bind(&from_rel)
    .execute(&mut *tx)
    .await?;
    sqlx::query("DELETE FROM subscription_files WHERE rel_path = ?")
        .bind(&from_rel)
        .execute(&mut *tx)
        .await?;
    if let Some(parent) = to_abs.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    // Finish the move and commit together even if the HTTP request is cancelled.
    tokio::spawn(async move {
        std::fs::rename(&from_abs, &to_abs)?;
        if let Err(error) = tx.commit().await {
            std::fs::rename(&to_abs, &from_abs)?;
            return Err(AppError::Database(error));
        }
        Ok(())
    })
    .await
    .map_err(|e| AppError::Internal(e.to_string()))??;

    state.scheduler.reload();
    Ok(Json(serde_json::json!({ "from": from_rel, "to": to_rel })))
}

fn collect_script_files(root: &Path) -> Vec<(String, u64, Option<String>)> {
    let mut results = Vec::new();
    let mut stack = vec![root.to_path_buf()];

    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name();
            if name.to_string_lossy().starts_with('.') {
                continue;
            }
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if meta.is_dir() {
                stack.push(path);
            } else if meta.is_file() {
                if let Ok(rel) = path.strip_prefix(root) {
                    let rel_str = rel.to_string_lossy().replace('\\', "/");
                    let modified_at = meta
                        .modified()
                        .ok()
                        .map(|t| DateTime::<Utc>::from(t).to_rfc3339());
                    results.push((rel_str, meta.len(), modified_at));
                }
            }
        }
    }

    results
}
