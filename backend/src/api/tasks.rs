use axum::{
    Json,
    extract::{Path, State},
};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::AppState;
use crate::api::system::resolve_default_timeout;
use crate::core::parser::{normalize_cron_expr, sanitize_script_path};
use crate::core::runtime::detect_runtime;
use crate::error::{AppError, AppResult};
use crate::models::{Task, TaskView};

#[derive(Deserialize)]
pub struct CreateTaskRequest {
    pub name: String,
    pub script_path: String,
    pub cron_expr: Option<String>,
    #[serde(default)]
    pub labels: String,
    #[serde(default)]
    pub timeout_secs: Option<i64>,
    #[serde(default)]
    pub runtime: Option<String>,
}

#[derive(Deserialize)]
pub struct UpdateTaskRequest {
    pub name: Option<String>,
    #[serde(default, deserialize_with = "crate::api::deserialize_nullable_patch")]
    pub cron_expr: Option<Option<String>>,
    pub enabled: Option<bool>,
    pub pinned: Option<bool>,
    pub labels: Option<String>,
    pub cron_locked: Option<bool>,
    pub timeout_secs: Option<i64>,
    pub runtime: Option<String>,
}

#[derive(Deserialize)]
pub struct BatchTaskRequest {
    pub ids: Vec<String>,
    /// "run" | "kill" | "enable" | "disable" | "delete" | "pin" | "unpin"
    pub action: String,
}

#[derive(Serialize)]
pub struct RunTriggerResponse {
    pub run_id: String,
    pub task_id: String,
}

pub async fn list_tasks(State(state): State<AppState>) -> AppResult<Json<Vec<TaskView>>> {
    let tasks: Vec<Task> =
        sqlx::query_as("SELECT * FROM tasks ORDER BY pinned DESC, created_at DESC")
            .fetch_all(&state.pool)
            .await?;

    let views = tasks
        .into_iter()
        .map(|task| {
            let active_run_id = state.runner.is_task_running(&task.id);
            let is_running = active_run_id.is_some();
            TaskView {
                task,
                is_running,
                active_run_id,
            }
        })
        .collect();

    Ok(Json(views))
}

pub async fn create_task(
    State(state): State<AppState>,
    Json(req): Json<CreateTaskRequest>,
) -> AppResult<Json<TaskView>> {
    let name = req.name.trim();
    if name.is_empty() {
        return Err(AppError::BadRequest("任务名称不能为空".to_string()));
    }
    let rel = sanitize_script_path(&req.script_path)?;
    let mut tx = state.pool.begin_with("BEGIN IMMEDIATE").await?;
    let dup_exists: Option<(String,)> =
        sqlx::query_as("SELECT id FROM tasks WHERE script_path = ?")
            .bind(&rel)
            .fetch_optional(&mut *tx)
            .await?;
    if dup_exists.is_some() {
        return Err(AppError::Conflict(format!("该脚本路径已关联定时任务: {rel}")));
    }
    let cron_expr = match req.cron_expr {
        Some(raw) if !raw.trim().is_empty() => {
            normalize_cron_expr(&raw)?;
            Some(raw.trim().to_string())
        }
        _ => None,
    };

    let runtime = req
        .runtime
        .filter(|r| matches!(r.as_str(), "bun" | "shell"))
        .unwrap_or_else(|| detect_runtime(&rel));

    // Create a minimal stub script if file doesn't exist yet
    let abs = state.config.scripts_dir().join(&rel);
    if !abs.exists() {
        if let Some(parent) = abs.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        let stub = if runtime == "shell" {
            format!("#!/usr/bin/env bash\n# @name: {name}\necho \"Running {name}\"\n")
        } else {
            format!("// @name: {name}\nconsole.log(\"Running {name}\");\n")
        };
        tokio::fs::write(&abs, stub.as_bytes()).await?;
    }

    let id = uuid::Uuid::now_v7().to_string();
    let now = Utc::now().to_rfc3339();
    let timeout_secs = match req.timeout_secs {
        Some(t) => t.max(0),
        None => resolve_default_timeout(&mut *tx).await,
    };

    sqlx::query(
        "INSERT INTO tasks (id, name, script_path, runtime, cron_expr, enabled, pinned, labels, timeout_secs, precache_status, created_at, updated_at)
         VALUES (?, ?, ?, ?, ?, 1, 0, ?, ?, 'idle', ?, ?)",
    )
    .bind(&id)
    .bind(name)
    .bind(&rel)
    .bind(&runtime)
    .bind(&cron_expr)
    .bind(req.labels.trim())
    .bind(timeout_secs)
    .bind(&now)
    .bind(&now)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;

    state.scheduler.reload();

    let created: Task = sqlx::query_as("SELECT * FROM tasks WHERE id = ?")
        .bind(&id)
        .fetch_one(&state.pool)
        .await?;

    Ok(Json(TaskView {
        task: created,
        is_running: false,
        active_run_id: None,
    }))
}

pub async fn get_task(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> AppResult<Json<TaskView>> {
    let task: Task = sqlx::query_as("SELECT * FROM tasks WHERE id = ?")
        .bind(&id)
        .fetch_optional(&state.pool)
        .await?
        .ok_or_else(|| AppError::NotFound(format!("Task not found: {id}")))?;

    let active_run_id = state.runner.is_task_running(&task.id);
    Ok(Json(TaskView {
        is_running: active_run_id.is_some(),
        active_run_id,
        task,
    }))
}

pub async fn update_task(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<UpdateTaskRequest>,
) -> AppResult<Json<TaskView>> {
    let existing: Task = sqlx::query_as("SELECT * FROM tasks WHERE id = ?")
        .bind(&id)
        .fetch_optional(&state.pool)
        .await?
        .ok_or_else(|| AppError::NotFound(format!("Task not found: {id}")))?;

    let name = req.name.unwrap_or_else(|| existing.name.clone());
    let cron_expr = match req.cron_expr {
        Some(Some(raw)) => {
            let trimmed = raw.trim().to_string();
            if trimmed.is_empty() {
                None
            } else {
                normalize_cron_expr(&trimmed)?;
                Some(trimmed)
            }
        }
        Some(None) => None,
        None => existing.cron_expr.clone(),
    };
    let enabled = req
        .enabled
        .map(|b| if b { 1 } else { 0 })
        .unwrap_or(existing.enabled);
    let pinned = req
        .pinned
        .map(|b| if b { 1 } else { 0 })
        .unwrap_or(existing.pinned);
    let labels = req.labels.unwrap_or(existing.labels);
    let timeout_secs = req.timeout_secs.unwrap_or(existing.timeout_secs).max(0);
    let runtime = match req.runtime {
        Some(rt) => {
            if !matches!(rt.as_str(), "bun" | "shell") {
                return Err(AppError::BadRequest(format!("Unsupported runtime: {rt}")));
            }
            rt
        }
        None => existing.runtime,
    };

    let metadata_changed = name != existing.name
        || cron_expr != existing.cron_expr
        || timeout_secs != existing.timeout_secs;
    let cron_locked = req
        .cron_locked
        .map(|b| if b { 1 } else { 0 })
        .unwrap_or_else(|| if metadata_changed { 1 } else { existing.cron_locked });

    let now = Utc::now().to_rfc3339();
    sqlx::query(
        "UPDATE tasks SET name = ?, cron_expr = ?, enabled = ?, pinned = ?, labels = ?, cron_locked = ?, timeout_secs = ?, runtime = ?, updated_at = ? WHERE id = ?",
    )
    .bind(&name)
    .bind(&cron_expr)
    .bind(enabled)
    .bind(pinned)
    .bind(labels.trim())
    .bind(cron_locked)
    .bind(timeout_secs)
    .bind(&runtime)
    .bind(&now)
    .bind(&id)
    .execute(&state.pool)
    .await?;

    state.scheduler.reload();

    let updated: Task = sqlx::query_as("SELECT * FROM tasks WHERE id = ?")
        .bind(&id)
        .fetch_one(&state.pool)
        .await?;

    let active_run_id = state.runner.is_task_running(&updated.id);
    Ok(Json(TaskView {
        is_running: active_run_id.is_some(),
        active_run_id,
        task: updated,
    }))
}

pub async fn delete_task(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> AppResult<Json<Value>> {
    let _ = state.runner.kill_task(&id).await;
    let res = sqlx::query("DELETE FROM tasks WHERE id = ?")
        .bind(&id)
        .execute(&state.pool)
        .await?;
    if res.rows_affected() == 0 {
        return Err(AppError::NotFound(format!("Task not found: {id}")));
    }
    let _ = tokio::fs::remove_dir_all(state.config.logs_dir().join(&id)).await;
    state.scheduler.reload();
    Ok(Json(json!({ "deleted": id })))
}

pub async fn batch_tasks(
    State(state): State<AppState>,
    Json(req): Json<BatchTaskRequest>,
) -> AppResult<Json<Value>> {
    let now = Utc::now().to_rfc3339();
    let mut affected = 0usize;

    for id in &req.ids {
        match req.action.as_str() {
            "enable" => {
                let r = sqlx::query("UPDATE tasks SET enabled = 1, updated_at = ? WHERE id = ?")
                    .bind(&now)
                    .bind(id)
                    .execute(&state.pool)
                    .await?;
                affected += r.rows_affected() as usize;
            }
            "disable" => {
                let r = sqlx::query("UPDATE tasks SET enabled = 0, updated_at = ? WHERE id = ?")
                    .bind(&now)
                    .bind(id)
                    .execute(&state.pool)
                    .await?;
                affected += r.rows_affected() as usize;
            }
            "pin" => {
                let r = sqlx::query("UPDATE tasks SET pinned = 1, updated_at = ? WHERE id = ?")
                    .bind(&now)
                    .bind(id)
                    .execute(&state.pool)
                    .await?;
                affected += r.rows_affected() as usize;
            }
            "unpin" => {
                let r = sqlx::query("UPDATE tasks SET pinned = 0, updated_at = ? WHERE id = ?")
                    .bind(&now)
                    .bind(id)
                    .execute(&state.pool)
                    .await?;
                affected += r.rows_affected() as usize;
            }
            "delete" => {
                let _ = state.runner.kill_task(id).await;
                let r = sqlx::query("DELETE FROM tasks WHERE id = ?")
                    .bind(id)
                    .execute(&state.pool)
                    .await?;
                if r.rows_affected() > 0 {
                    let _ = tokio::fs::remove_dir_all(state.config.logs_dir().join(id)).await;
                }
                affected += r.rows_affected() as usize;
            }
            "run" => {
                if let Some(task) = sqlx::query_as::<_, Task>("SELECT * FROM tasks WHERE id = ?")
                    .bind(id)
                    .fetch_optional(&state.pool)
                    .await?
                {
                    if state.runner.spawn_run(task, "manual").await.is_ok() {
                        affected += 1;
                    }
                }
            }
            "kill" => {
                if state.runner.kill_task(id).await.unwrap_or(false) {
                    affected += 1;
                }
            }
            other => {
                return Err(AppError::BadRequest(format!(
                    "Unsupported batch action: {other}"
                )));
            }
        }
    }

    state.scheduler.reload();
    Ok(Json(json!({ "action": req.action, "affected": affected })))
}

pub async fn run_task_now(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> AppResult<Json<RunTriggerResponse>> {
    let task: Task = sqlx::query_as("SELECT * FROM tasks WHERE id = ?")
        .bind(&id)
        .fetch_optional(&state.pool)
        .await?
        .ok_or_else(|| AppError::NotFound(format!("Task not found: {id}")))?;

    let run_id = state.runner.spawn_run(task, "manual").await?;
    Ok(Json(RunTriggerResponse {
        run_id,
        task_id: id,
    }))
}

pub async fn kill_task(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> AppResult<Json<Value>> {
    let killed = state.runner.kill_task(&id).await?;
    Ok(Json(json!({ "killed": killed })))
}
