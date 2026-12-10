use std::collections::VecDeque;
use std::io::SeekFrom;

use axum::{
    Json,
    extract::{
        Path, Query, State,
        ws::{Message, WebSocket, WebSocketUpgrade},
    },
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio::sync::broadcast::error::RecvError;

const WS_REPLAY_MAX_BYTES: u64 = 2 * 1024 * 1024; // 2 MiB
const WS_REPLAY_MAX_LINES: usize = 4_000;
const WS_DEDUP_TAIL: usize = 16;

use crate::AppState;
use crate::core::log_hub::LogEvent;
use crate::error::{AppError, AppResult};
use crate::models::{TaskRun, TaskRunWithName};

#[derive(Deserialize)]
pub struct ListRunsQuery {
    pub task_id: Option<String>,
    #[serde(default = "default_limit")]
    pub limit: i64,
    #[serde(default)]
    pub offset: i64,
}

fn default_limit() -> i64 {
    50
}

pub async fn list_runs(
    State(state): State<AppState>,
    Query(q): Query<ListRunsQuery>,
) -> AppResult<Json<Vec<TaskRunWithName>>> {
    let limit = q.limit.clamp(1, 200);
    let offset = q.offset.max(0);

    let runs: Vec<TaskRunWithName> = if let Some(task_id) = q.task_id {
        sqlx::query_as(
            "SELECT r.id, r.task_id, t.name AS task_name, t.script_path, r.trigger_type,
                    r.status, r.pid, r.exit_code, r.started_at, r.finished_at, r.duration_ms, r.log_path
             FROM task_runs r
             JOIN tasks t ON t.id = r.task_id
             WHERE r.task_id = ?
             ORDER BY r.started_at DESC
             LIMIT ? OFFSET ?",
        )
        .bind(task_id)
        .bind(limit)
        .bind(offset)
        .fetch_all(&state.pool)
        .await?
    } else {
        sqlx::query_as(
            "SELECT r.id, r.task_id, t.name AS task_name, t.script_path, r.trigger_type,
                    r.status, r.pid, r.exit_code, r.started_at, r.finished_at, r.duration_ms, r.log_path
             FROM task_runs r
             JOIN tasks t ON t.id = r.task_id
             ORDER BY r.started_at DESC
             LIMIT ? OFFSET ?",
        )
        .bind(limit)
        .bind(offset)
        .fetch_all(&state.pool)
        .await?
    };

    Ok(Json(runs))
}

pub async fn get_run(
    State(state): State<AppState>,
    Path(run_id): Path<String>,
) -> AppResult<Json<TaskRun>> {
    let run: TaskRun = sqlx::query_as("SELECT * FROM task_runs WHERE id = ?")
        .bind(&run_id)
        .fetch_optional(&state.pool)
        .await?
        .ok_or_else(|| AppError::NotFound(format!("Run not found: {run_id}")))?;
    Ok(Json(run))
}

pub async fn get_run_log(
    State(state): State<AppState>,
    Path(run_id): Path<String>,
) -> AppResult<Response> {
    let run: TaskRun = sqlx::query_as("SELECT * FROM task_runs WHERE id = ?")
        .bind(&run_id)
        .fetch_optional(&state.pool)
        .await?
        .ok_or_else(|| AppError::NotFound(format!("Run not found: {run_id}")))?;

    let abs = state.config.data_dir.join(&run.log_path);
    let content = match tokio::fs::read_to_string(&abs).await {
        Ok(c) => c,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(AppError::Io(e)),
    };

    Ok((
        StatusCode::OK,
        [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
        content,
    )
        .into_response())
}

pub async fn kill_run(
    State(state): State<AppState>,
    Path(run_id): Path<String>,
) -> AppResult<Json<serde_json::Value>> {
    let killed = state.runner.kill_run(&run_id).await?;
    Ok(Json(serde_json::json!({ "killed": killed })))
}

pub async fn ws_run_logs(
    ws: WebSocketUpgrade,
    State(state): State<AppState>,
    Path(run_id): Path<String>,
) -> AppResult<Response> {
    let run: TaskRun = sqlx::query_as("SELECT * FROM task_runs WHERE id = ?")
        .bind(&run_id)
        .fetch_optional(&state.pool)
        .await?
        .ok_or_else(|| AppError::NotFound(format!("Run not found: {run_id}")))?;

    Ok(ws.on_upgrade(move |socket| handle_ws_stream(socket, state, run)))
}

async fn handle_ws_stream(socket: WebSocket, state: AppState, run: TaskRun) {
    let (mut sender, mut receiver) = socket.split();

    // Subscribe BEFORE reading existing log file so no lines are lost in the gap
    let mut rx = state.log_hub.subscribe(&run.id);

    let abs_log = state.config.data_dir.join(&run.log_path);
    let mut skip_tail: VecDeque<String> = VecDeque::with_capacity(WS_DEDUP_TAIL);
    if let Ok((tail_lines, truncated)) =
        read_log_tail(&abs_log, WS_REPLAY_MAX_BYTES, WS_REPLAY_MAX_LINES).await
    {
        if truncated {
            let notice = LogEvent::Log {
                stream: "system".to_string(),
                line: "[seiryu] 日志较大，仅回放尾部内容（完整内容请下载查看）".to_string(),
                ts: String::new(),
            };
            if let Ok(payload) = serde_json::to_string(&notice) {
                if sender.send(Message::Text(payload.into())).await.is_err() {
                    return;
                }
            }
        }
        for line in tail_lines {
            if skip_tail.len() == WS_DEDUP_TAIL {
                skip_tail.pop_front();
            }
            skip_tail.push_back(line.clone());
            let evt = LogEvent::Log {
                stream: "stdout".to_string(),
                line,
                ts: String::new(),
            };
            if let Ok(payload) = serde_json::to_string(&evt) {
                if sender.send(Message::Text(payload.into())).await.is_err() {
                    return;
                }
            }
        }
    }

    let Some(mut broadcast_rx) = rx.take() else {
        // Run is already completed; emit final status frame from DB and close
        if let Ok(Some(latest)) =
            sqlx::query_as::<_, TaskRun>("SELECT * FROM task_runs WHERE id = ?")
                .bind(&run.id)
                .fetch_optional(&state.pool)
                .await
        {
            let evt = LogEvent::Status {
                status: latest.status,
                exit_code: latest.exit_code,
                duration_ms: latest.duration_ms,
                finished_at: latest.finished_at,
            };
            if let Ok(payload) = serde_json::to_string(&evt) {
                let _ = sender.send(Message::Text(payload.into())).await;
            }
        }
        let _ = sender.close().await;
        return;
    };

    loop {
        tokio::select! {
            msg = broadcast_rx.recv() => {
                match msg {
                    Ok(event) => {
                        if let LogEvent::Log { ref line, .. } = event {
                            if let Some(pos) = skip_tail.iter().position(|s| s == line) {
                                skip_tail.remove(pos);
                                continue;
                            }
                            skip_tail.clear();
                        }
                        let is_status = matches!(event, LogEvent::Status { .. });
                        if let Ok(payload) = serde_json::to_string(&event) {
                            if sender.send(Message::Text(payload.into())).await.is_err() {
                                break;
                            }
                        }
                        if is_status {
                            let _ = sender.close().await;
                            break;
                        }
                    }
                    Err(RecvError::Lagged(n)) => {
                        let warn = LogEvent::Log {
                            stream: "system".to_string(),
                            line: format!("[seiryu] skipped {n} log lines due to slow consumer"),
                            ts: chrono::Utc::now().to_rfc3339(),
                        };
                        if let Ok(payload) = serde_json::to_string(&warn) {
                            if sender.send(Message::Text(payload.into())).await.is_err() {
                                break;
                            }
                        }
                    }
                    Err(RecvError::Closed) => {
                        if let Ok(Some(latest)) =
                            sqlx::query_as::<_, TaskRun>("SELECT * FROM task_runs WHERE id = ?")
                                .bind(&run.id)
                                .fetch_optional(&state.pool)
                                .await
                        {
                            let evt = LogEvent::Status {
                                status: latest.status,
                                exit_code: latest.exit_code,
                                duration_ms: latest.duration_ms,
                                finished_at: latest.finished_at,
                            };
                            if let Ok(payload) = serde_json::to_string(&evt) {
                                let _ = sender.send(Message::Text(payload.into())).await;
                            }
                        }
                        let _ = sender.close().await;
                        break;
                    }
                }
            }
            client_msg = receiver.next() => {
                match client_msg {
                    Some(Ok(Message::Close(_))) | None => break,
                    Some(Ok(Message::Ping(p))) => {
                        if sender.send(Message::Pong(p)).await.is_err() {
                            break;
                        }
                    }
                    _ => {}
                }
            }
        }
    }
}

async fn read_log_tail(
    path: &std::path::Path,
    max_bytes: u64,
    max_lines: usize,
) -> std::io::Result<(Vec<String>, bool)> {
    let mut file = tokio::fs::File::open(path).await?;
    let len = file.metadata().await?.len();
    let mut truncated = false;
    if len > max_bytes {
        file.seek(SeekFrom::End(-(max_bytes as i64))).await?;
        truncated = true;
    }
    let cap = len.min(max_bytes) as usize;
    let mut buf = Vec::with_capacity(cap);
    file.read_to_end(&mut buf).await?;

    let slice = if truncated {
        if let Some(pos) = buf.iter().position(|&b| b == b'\n') {
            &buf[pos + 1..]
        } else {
            &buf[..]
        }
    } else {
        &buf[..]
    };

    let text = String::from_utf8_lossy(slice);
    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
    if lines.len() > max_lines {
        let drop_n = lines.len() - max_lines;
        lines.drain(..drop_n);
        truncated = true;
    }
    Ok((lines, truncated))
}

#[cfg(test)]
mod tests {
    use super::read_log_tail;

    #[tokio::test]
    async fn read_log_tail_bounds_bytes_and_lines() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("big.log");
        let content: String = (1..=200).map(|i| format!("line-{i:04}\n")).collect();
        tokio::fs::write(&path, content.as_bytes()).await.unwrap();

        let (lines, truncated) = read_log_tail(&path, 128, 5).await.unwrap();
        assert!(truncated);
        assert_eq!(lines, vec!["line-0196", "line-0197", "line-0198", "line-0199", "line-0200"]);

        let (all, trunc_small) = read_log_tail(&path, 65_536, 500).await.unwrap();
        assert!(!trunc_small);
        assert_eq!(all.len(), 200);
    }
}
