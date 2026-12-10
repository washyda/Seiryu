use std::io::SeekFrom;

use axum::{
    Json,
    body::{Body, Bytes},
    extract::{
        Path, Query, State,
        ws::{Message, WebSocket, WebSocketUpgrade},
    },
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use futures_util::{SinkExt, StreamExt, stream};
use serde::Deserialize;
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio::sync::broadcast::error::RecvError;

const WS_REPLAY_MAX_BYTES: u64 = 2 * 1024 * 1024; // 2 MiB
const WS_REPLAY_MAX_LINES: usize = 4_000;
const LOG_STREAM_CHUNK_BYTES: usize = 16 * 1024;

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
    let file = match tokio::fs::File::open(&abs).await {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok((
                StatusCode::OK,
                [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
                Body::empty(),
            )
                .into_response());
        }
        Err(e) => return Err(AppError::Io(e)),
    };

    let chunk_stream = stream::try_unfold(
        (file, vec![0u8; LOG_STREAM_CHUNK_BYTES]),
        |(mut file, mut buf)| async move {
            let n = file.read(&mut buf).await?;
            if n == 0 {
                Ok::<_, std::io::Error>(None)
            } else {
                let chunk = Bytes::copy_from_slice(&buf[..n]);
                Ok(Some((chunk, (file, buf))))
            }
        },
    );

    Ok((
        StatusCode::OK,
        [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
        Body::from_stream(chunk_stream),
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
    let mut replayed_through_seq: u64 = 0;
    if let Ok((tail_lines, truncated, total_complete_lines)) = read_log_tail(
        &abs_log,
        WS_REPLAY_MAX_BYTES,
        WS_REPLAY_MAX_LINES,
        rx.is_some(),
    )
    .await
    {
        replayed_through_seq = total_complete_lines;
        if truncated {
            let notice = LogEvent::Log {
                seq: None,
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
        let first_seq = total_complete_lines.saturating_sub(tail_lines.len() as u64) + 1;
        for (idx, line) in tail_lines.into_iter().enumerate() {
            let seq = if idx < total_complete_lines as usize {
                Some(first_seq + idx as u64)
            } else {
                None
            };
            let evt = LogEvent::Log {
                seq,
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
                        if let LogEvent::Log { seq: Some(seq), .. } = event {
                            if seq <= replayed_through_seq {
                                continue;
                            }
                            replayed_through_seq = seq;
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
                            seq: None,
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
    complete_lines_only: bool,
) -> std::io::Result<(Vec<String>, bool, u64)> {
    let mut file = tokio::fs::File::open(path).await?;
    let mut scan_buf = [0u8; LOG_STREAM_CHUNK_BYTES];
    let mut total_bytes: u64 = 0;
    let mut complete_lines: u64 = 0;
    let mut last_nl_end: u64 = 0;

    loop {
        let n = file.read(&mut scan_buf).await?;
        if n == 0 {
            break;
        }
        for (i, &b) in scan_buf[..n].iter().enumerate() {
            if b == b'\n' {
                complete_lines += 1;
                last_nl_end = total_bytes + i as u64 + 1;
            }
        }
        total_bytes += n as u64;
    }

    let effective_len = if complete_lines_only {
        last_nl_end
    } else {
        total_bytes
    };
    if effective_len == 0 {
        return Ok((Vec::new(), false, complete_lines));
    }

    let start = effective_len.saturating_sub(max_bytes);
    let mut truncated = start > 0;
    let to_read = effective_len - start;
    file.seek(SeekFrom::Start(start)).await?;
    let mut buf = Vec::with_capacity(to_read as usize);
    (&mut file).take(to_read).read_to_end(&mut buf).await?;

    let slice = if truncated {
        if let Some(pos) = buf.iter().position(|&b| b == b'\n') {
            &buf[pos + 1..]
        } else {
            &buf[..]
        }
    } else {
        &buf[..]
    };

    let mut lines: Vec<String> = if slice.is_empty() {
        Vec::new()
    } else {
        let body = slice.strip_suffix(b"\n").unwrap_or(slice);
        body.split(|&b| b == b'\n')
            .map(|raw| {
                let trimmed = raw.strip_suffix(b"\r").unwrap_or(raw);
                String::from_utf8_lossy(trimmed).into_owned()
            })
            .collect()
    };

    if lines.len() > max_lines {
        let drop_n = lines.len() - max_lines;
        lines.drain(..drop_n);
        truncated = true;
    }
    Ok((lines, truncated, complete_lines))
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

        let (lines, truncated, total) = read_log_tail(&path, 128, 5, true).await.unwrap();
        assert!(truncated);
        assert_eq!(total, 200);
        assert_eq!(lines, vec!["line-0196", "line-0197", "line-0198", "line-0199", "line-0200"]);

        let (all, trunc_small, total_small) = read_log_tail(&path, 65_536, 500, true).await.unwrap();
        assert!(!trunc_small);
        assert_eq!(total_small, 200);
        assert_eq!(all.len(), 200);

        tokio::fs::write(&path, b"first\n\npartial").await.unwrap();
        let (live_lines, _, live_total) = read_log_tail(&path, 65_536, 500, true).await.unwrap();
        assert_eq!(live_total, 2);
        assert_eq!(live_lines, vec!["first", ""]);
    }
}
