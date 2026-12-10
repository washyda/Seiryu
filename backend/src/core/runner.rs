use std::collections::{BTreeMap, HashMap};
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::Utc;
use dashmap::DashMap;
use sqlx::SqlitePool;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, BufWriter};
use tokio::process::Command;
use tokio::sync::{mpsc, watch};
use tokio_util::sync::CancellationToken;

use crate::config::AppConfig;
use crate::core::log_hub::{LogEvent, LogHub};
use crate::core::notify;
use crate::core::runtime::{build_exec_command, build_precache_command};
use crate::error::{AppError, AppResult};
use crate::models::{EnvMergeRule, EnvVar, Task};

#[derive(Clone)]
struct RunningHandle {
    cancel: CancellationToken,
    done: watch::Receiver<bool>,
}

struct ActiveRunGuard {
    runner: Arc<TaskRunner>,
    task_id: String,
    run_id: String,
    done_tx: watch::Sender<bool>,
}

impl Drop for ActiveRunGuard {
    fn drop(&mut self) {
        self.runner.active_runs.remove(&self.run_id);
        if let Some(cur) = self.runner.active_by_task.get(&self.task_id) {
            if cur.value() == &self.run_id {
                drop(cur);
                self.runner.active_by_task.remove(&self.task_id);
            }
        }
        self.runner.log_hub.close_channel(&self.run_id);
        self.done_tx.send_replace(true);
    }
}

pub struct TaskRunner {
    pool: SqlitePool,
    config: Arc<AppConfig>,
    log_hub: Arc<LogHub>,
    active_runs: DashMap<String, RunningHandle>,
    active_by_task: DashMap<String, String>,
}

impl TaskRunner {
    pub fn new(pool: SqlitePool, config: Arc<AppConfig>, log_hub: Arc<LogHub>) -> Self {
        Self {
            pool,
            config,
            log_hub,
            active_runs: DashMap::new(),
            active_by_task: DashMap::new(),
        }
    }

    pub fn is_task_running(&self, task_id: &str) -> Option<String> {
        self.active_by_task.get(task_id).map(|v| v.value().clone())
    }

    pub fn is_run_active(&self, run_id: &str) -> bool {
        self.active_runs.contains_key(run_id)
    }

    /// Spawns an asynchronous task execution immediately and returns its `run_id`.
    pub async fn spawn_run(
        self: &Arc<Self>,
        task: Task,
        trigger_type: &str,
    ) -> AppResult<String> {
        let abs_script = self.config.scripts_dir().join(&task.script_path);
        if !abs_script.exists() {
            return Err(AppError::NotFound(format!(
                "Script file not found: {}",
                task.script_path
            )));
        }

        let run_id = uuid::Uuid::now_v7().to_string();
        // Atomically claim the active slot so rapid double-clicks cannot overlap and orphan a run
        match self.active_by_task.entry(task.id.clone()) {
            dashmap::mapref::entry::Entry::Occupied(_) => {
                return Err(AppError::Conflict(format!(
                    "任务「{}」正在运行中，请等待完成或先停止",
                    task.name
                )));
            }
            dashmap::mapref::entry::Entry::Vacant(v) => {
                v.insert(run_id.clone());
            }
        }

        let started_at = Utc::now().to_rfc3339();
        let rel_log_path = format!("logs/{}/{}.log", task.id, run_id);
        let abs_log_path = self.config.data_dir.join(&rel_log_path);

        let setup_res: AppResult<BTreeMap<String, String>> = async {
            if let Some(parent) = abs_log_path.parent() {
                tokio::fs::create_dir_all(parent).await?;
            }

            // Insert initial running record
            sqlx::query(
                "INSERT INTO task_runs (id, task_id, trigger_type, status, started_at, log_path)
                 VALUES (?, ?, ?, 'running', ?, ?)",
            )
            .bind(&run_id)
            .bind(&task.id)
            .bind(trigger_type)
            .bind(&started_at)
            .bind(&rel_log_path)
            .execute(&self.pool)
            .await?;

            sqlx::query(
                "UPDATE tasks SET last_run_id = ?, last_status = 'running', last_run_at = ?, updated_at = ? WHERE id = ?",
            )
            .bind(&run_id)
            .bind(&started_at)
            .bind(&started_at)
            .bind(&task.id)
            .execute(&self.pool)
            .await?;

            self.build_env_map(&task, &run_id).await
        }
        .await;

        let merged_envs = match setup_res {
            Ok(envs) => envs,
            Err(e) => {
                self.active_by_task.remove(&task.id);
                return Err(e);
            }
        };

        self.log_hub.open_channel(&run_id);

        let cancel = CancellationToken::new();
        let (done_tx, done_rx) = watch::channel(false);
        self.active_runs.insert(
            run_id.clone(),
            RunningHandle {
                cancel: cancel.clone(),
                done: done_rx,
            },
        );

        let runner = Arc::clone(self);
        let run_id_clone = run_id.clone();
        let trigger = trigger_type.to_string();

        tokio::spawn(async move {
            runner
                .execute_lifecycle(
                    task,
                    run_id_clone,
                    trigger,
                    abs_script,
                    abs_log_path,
                    merged_envs,
                    cancel,
                    done_tx,
                )
                .await;
        });

        Ok(run_id)
    }

    pub async fn kill_run(&self, run_id: &str) -> AppResult<bool> {
        let Some(handle) = self.active_runs.get(run_id).map(|h| h.clone()) else {
            return Ok(false);
        };
        // Signal ownership lives exclusively in execute_lifecycle to prevent double killpg/PID reuse races
        handle.cancel.cancel();
        Ok(true)
    }

    pub async fn kill_task(&self, task_id: &str) -> AppResult<bool> {
        let Some(run_id) = self.active_by_task.get(task_id).map(|v| v.value().clone()) else {
            return Ok(false);
        };
        self.kill_run(&run_id).await
    }

    pub async fn kill_all(&self) {
        let handles: Vec<RunningHandle> = self.active_runs.iter().map(|e| e.value().clone()).collect();
        for h in &handles {
            h.cancel.cancel();
        }
        let wait_all = async {
            for mut h in handles {
                let _ = h.done.wait_for(|&done| done).await;
            }
        };
        let _ = tokio::time::timeout(Duration::from_secs(2), wait_all).await;
    }

    async fn load_config_sh_env(config: &AppConfig, env_map: &mut BTreeMap<String, String>) {
        if let Ok(cfg_text) = tokio::fs::read_to_string(config.config_file_path()).await {
            for (k, v) in crate::api::config_file::parse_config_sh_exports(&cfg_text) {
                env_map.insert(k, v);
            }
        }
    }

    async fn apply_bun_runtime_env(
        pool: &SqlitePool,
        config: &AppConfig,
        env_map: &mut BTreeMap<String, String>,
    ) {
        env_map.insert(
            "BUN_INSTALL_CACHE_DIR".to_string(),
            config.effective_bun_cache_dir().to_string_lossy().to_string(),
        );
        if let Ok(Some(reg)) = sqlx::query_scalar::<_, String>(
            "SELECT value FROM settings WHERE key = 'npm_registry'",
        )
        .fetch_optional(pool)
        .await
        {
            if !reg.trim().is_empty() {
                env_map.insert("NPM_CONFIG_REGISTRY".to_string(), reg.trim().to_string());
            }
        }
    }

    /// Builds shared base environment variables for Bun tooling (`precache_task`, `GcService`),
    /// merging `data/config.sh` exports, `effective_bun_cache_dir()`, and `settings.npm_registry`.
    pub async fn build_bun_base_env(
        pool: &SqlitePool,
        config: &AppConfig,
    ) -> BTreeMap<String, String> {
        let mut env_map = BTreeMap::new();
        Self::load_config_sh_env(config, &mut env_map).await;
        Self::apply_bun_runtime_env(pool, config, &mut env_map).await;
        env_map
    }

    async fn build_env_map(
        &self,
        task: &Task,
        run_id: &str,
    ) -> AppResult<BTreeMap<String, String>> {
        let vars: Vec<EnvVar> = sqlx::query_as(
            "SELECT * FROM env_vars WHERE enabled = 1 ORDER BY key ASC, sort_order ASC, created_at ASC",
        )
        .fetch_all(&self.pool)
        .await?;

        let rules: Vec<EnvMergeRule> = sqlx::query_as("SELECT * FROM env_merge_rules")
            .fetch_all(&self.pool)
            .await?;

        let default_delim: String = sqlx::query_scalar::<_, String>(
            "SELECT value FROM settings WHERE key = 'default_env_delimiter'",
        )
        .fetch_optional(&self.pool)
        .await?
        .unwrap_or_else(|| "&".to_string());

        let mut env_map = BTreeMap::new();

        // 1. Load optional global defaults from data/config.sh (`export KEY=VAL`)
        Self::load_config_sh_env(&self.config, &mut env_map).await;

        // 2. Overlay managed env_vars (multi-account pool takes priority over config.sh)
        for (k, v) in merge_env_vars(&vars, &rules, &default_delim) {
            env_map.insert(k, v);
        }

        // Inject Seiryu built-in runtime & notification helper environment variables
        env_map.insert("SEIRYU_TASK_ID".to_string(), task.id.clone());
        env_map.insert("SEIRYU_TASK_NAME".to_string(), task.name.clone());
        env_map.insert("SEIRYU_RUN_ID".to_string(), run_id.to_string());
        env_map.insert(
            "SEIRYU_NOTIFY_URL".to_string(),
            format!("{}/api/v1/notify/emit", self.config.base_loopback_url),
        );
        env_map.insert(
            "SEIRYU_NOTIFY_TOKEN".to_string(),
            self.config.notify_internal_token.clone(),
        );

        Self::apply_bun_runtime_env(&self.pool, &self.config, &mut env_map).await;

        Ok(env_map)
    }

    #[allow(clippy::too_many_arguments)]
    async fn execute_lifecycle(
        self: Arc<Self>,
        task: Task,
        run_id: String,
        trigger: String,
        abs_script: std::path::PathBuf,
        abs_log_path: std::path::PathBuf,
        merged_envs: BTreeMap<String, String>,
        cancel: CancellationToken,
        done_tx: watch::Sender<bool>,
    ) {
        let _active_guard = ActiveRunGuard {
            runner: Arc::clone(&self),
            task_id: task.id.clone(),
            run_id: run_id.clone(),
            done_tx,
        };
        let started = Instant::now();
        let file = match tokio::fs::File::create(&abs_log_path).await {
            Ok(f) => f,
            Err(e) => {
                self.finish_run(&task, &run_id, "failed", None, started, &format!("Log file error: {e}"))
                    .await;
                return;
            }
        };

        let (line_tx, mut line_rx) = mpsc::channel::<(String, String)>(256);
        let log_hub = Arc::clone(&self.log_hub);
        let run_id_writer = run_id.clone();

        // Dedicated non-blocking log writer + broadcast pump with adaptive flush batching.
        // Events are broadcast strictly AFTER flushing their newline-terminated bytes to disk,
        // pairing each line with a monotonic 1-based `seq` for exact WS replay deduplication.
        let writer_handle = tokio::spawn(async move {
            let mut writer = BufWriter::new(file);
            let mut tail_lines: Vec<String> = Vec::new();
            let mut pending: Vec<LogEvent> = Vec::new();
            let mut written_bytes: u64 = 0;
            let mut seq: u64 = 0;
            let mut last_flush = Instant::now();
            while let Some((stream, raw_line)) = line_rx.recv().await {
                let line = if raw_line.contains(['\r', '\n']) {
                    raw_line.replace(['\r', '\n'], " ")
                } else {
                    raw_line
                };
                let ts = Utc::now().to_rfc3339();
                seq += 1;
                if writer.write_all(line.as_bytes()).await.is_ok()
                    && writer.write_all(b"\n").await.is_ok()
                {
                    written_bytes = written_bytes.saturating_add(line.len() as u64 + 1);
                }

                pending.push(LogEvent::Log {
                    seq: Some(seq),
                    stream,
                    line: line.clone(),
                    ts,
                });
                tail_lines.push(line);
                if tail_lines.len() > 25 {
                    tail_lines.remove(0);
                }

                // Flush immediately when caught up (real-time tailing) or at least every 100ms / 128 lines
                if line_rx.is_empty()
                    || last_flush.elapsed() >= Duration::from_millis(100)
                    || pending.len() >= 128
                {
                    let _ = writer.flush().await;
                    last_flush = Instant::now();
                    log_hub.commit_and_publish(&run_id_writer, written_bytes, seq, &mut pending);
                }
            }
            let _ = writer.flush().await;
            log_hub.commit_and_publish(&run_id_writer, written_bytes, seq, &mut pending);
            tail_lines.join("\n")
        });

        if cancel.is_cancelled() {
            let msg = "[seiryu] process killed by user".to_string();
            let _ = line_tx.send(("system".to_string(), msg.clone())).await;
            drop(line_tx);
            let tail = writer_handle.await.unwrap_or(msg);
            self.finish_run(&task, &run_id, "killed", None, started, &tail)
                .await;
            return;
        }

        let spec = build_exec_command(&task.runtime, &abs_script);
        let header_line = format!(
            "[seiryu] starting task '{}' ({}) via {} {}",
            task.name,
            trigger,
            spec.program,
            spec.args.join(" ")
        );
        let _ = line_tx.send(("system".to_string(), header_line)).await;

        let mut cmd = Command::new(&spec.program);
        cmd.args(&spec.args)
            .current_dir(self.config.scripts_dir())
            .envs(&merged_envs)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        #[cfg(unix)]
        cmd.process_group(0);

        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                let err_msg = format!(
                    "[seiryu] failed to spawn '{}': {e}",
                    spec.program
                );
                let _ = line_tx.send(("stderr".to_string(), err_msg.clone())).await;
                drop(line_tx);
                let tail = writer_handle.await.unwrap_or(err_msg);
                self.finish_run(&task, &run_id, "failed", None, started, &tail)
                    .await;
                return;
            }
        };

        let pid = child.id();
        if let Some(p) = pid {
            #[cfg(target_os = "linux")]
            let identity = super::process_recovery::identity(p).ok();
            #[cfg(not(target_os = "linux"))]
            let identity: Option<String> = None;
            let _ = sqlx::query("UPDATE task_runs SET pid = ?, process_identity = ? WHERE id = ?")
                .bind(p as i64).bind(identity)
                .bind(&run_id)
                .execute(&self.pool)
                .await;
        }

        let mut streams = tokio::task::JoinSet::new();
        if let Some(out) = child.stdout.take() {
            streams.spawn(pump_stream(out, "stdout", line_tx.clone()));
        }
        if let Some(err) = child.stderr.take() {
            streams.spawn(pump_stream(err, "stderr", line_tx.clone()));
        }

        let timeout_fut = async {
            if task.timeout_secs > 0 {
                tokio::time::sleep(Duration::from_secs(task.timeout_secs as u64)).await;
            } else {
                std::future::pending::<()>().await;
            }
        };

        let completion = async {
            observe_child_exit(&mut child).await?;
            // A descendant may keep an inherited pipe open after the script exits.
            // Keep the group leader unreaped on Unix until its pipes are drained.
            tokio::time::timeout(Duration::from_secs(5), async {
                while streams.join_next().await.is_some() {}
            })
            .await
            .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "log pipes still open after script exit"))?;
            child.wait().await
        };

        let (final_status, exit_code, stop_reason) = tokio::select! {
            biased;
            _ = cancel.cancelled() => ("killed", None, Some("process killed by user".to_string())),
            _ = timeout_fut => (
                "timeout", None, Some(format!("execution timed out after {}s", task.timeout_secs))
            ),
            result = completion => match result {
                Ok(status) => (
                    if status.success() { "success" } else { "failed" },
                    status.code().map(i64::from),
                    None,
                ),
                Err(e) => (
                    if e.kind() == std::io::ErrorKind::TimedOut { "timeout" } else { "failed" },
                    None,
                    Some(e.to_string()),
                ),
            },
        };
        if let Some(reason) = stop_reason {
            terminate_child_process_tree(&mut child, pid).await;
            let _ = line_tx.send(("system".to_string(), format!("[seiryu] {reason}"))).await;
            if tokio::time::timeout(Duration::from_secs(1), async {
                while streams.join_next().await.is_some() {}
            }).await.is_err() {
                streams.shutdown().await;
            }
        }

        let duration_ms = started.elapsed().as_millis() as i64;
        let _ = line_tx
            .send((
                "system".to_string(),
                format!(
                    "[seiryu] finished: status={final_status} exit_code={} duration={}ms",
                    exit_code
                        .map(|c| c.to_string())
                        .unwrap_or_else(|| "none".to_string()),
                    duration_ms
                ),
            ))
            .await;

        drop(line_tx);
        let tail = writer_handle.await.unwrap_or_default();

        self.finish_run(&task, &run_id, final_status, exit_code, started, &tail)
            .await;
    }

    async fn finish_run(
        &self,
        task: &Task,
        run_id: &str,
        status: &str,
        exit_code: Option<i64>,
        started: Instant,
        log_tail: &str,
    ) {
        let finished_at = Utc::now().to_rfc3339();
        let duration_ms = started.elapsed().as_millis() as i64;

        let _ = sqlx::query(
            "UPDATE task_runs SET status = ?, exit_code = ?, finished_at = ?, duration_ms = ? WHERE id = ?",
        )
        .bind(status)
        .bind(exit_code)
        .bind(&finished_at)
        .bind(duration_ms)
        .bind(run_id)
        .execute(&self.pool)
        .await;

        let _ = sqlx::query(
            "UPDATE tasks SET last_status = ?, last_duration_ms = ?, updated_at = ? WHERE id = ?",
        )
        .bind(status)
        .bind(duration_ms)
        .bind(&finished_at)
        .bind(&task.id)
        .execute(&self.pool)
        .await;

        self.log_hub.publish(
            run_id,
            LogEvent::Status {
                status: status.to_string(),
                exit_code,
                duration_ms: Some(duration_ms),
                finished_at: Some(finished_at),
            },
        );

        self.active_runs.remove(run_id);
        if let Some(cur) = self.active_by_task.get(&task.id) {
            if cur.value() == run_id {
                drop(cur);
                self.active_by_task.remove(&task.id);
            }
        }
        self.log_hub.close_channel(run_id);

        // Trigger configured notifications asynchronously (do not block cleanup)
        let is_success = status == "success";
        let pool = self.pool.clone();
        let title = format!("[Seiryu] {} — {}", task.name, status.to_uppercase());
        let body = format!(
            "Task: {}\nScript: {}\nStatus: {}\nExit Code: {}\nDuration: {}ms\n\n--- Output Tail ---\n{}",
            task.name,
            task.script_path,
            status,
            exit_code
                .map(|c| c.to_string())
                .unwrap_or_else(|| "N/A".to_string()),
            duration_ms,
            log_tail
        );
        tokio::spawn(async move {
            notify::dispatch_notifications(&pool, &title, &body, Some(is_success)).await;
        });
    }

    /// Background dependency pre-caching for Bun JS/TS scripts.
    pub async fn precache_task(
        pool: SqlitePool,
        config: Arc<AppConfig>,
        task_id: String,
        script_path: String,
        runtime: String,
    ) -> AppResult<()> {
        let abs_script = config.scripts_dir().join(&script_path);
        let Some(spec) = build_precache_command(&runtime, &abs_script) else {
            let now = Utc::now().to_rfc3339();
            let _ = sqlx::query(
                "UPDATE tasks SET precache_status = 'ready', precache_error = NULL, updated_at = ? WHERE id = ?",
            )
            .bind(&now)
            .bind(&task_id)
            .execute(&pool)
            .await;
            return Ok(());
        };

        let now = Utc::now().to_rfc3339();
        let _ = sqlx::query(
            "UPDATE tasks SET precache_status = 'running', precache_error = NULL, updated_at = ? WHERE id = ?",
        )
        .bind(&now)
        .bind(&task_id)
        .execute(&pool)
        .await;

        let base_env = Self::build_bun_base_env(&pool, &config).await;
        let scripts_dir = config.scripts_dir();
        let mut cmd = Command::new(&spec.program);
        cmd.args(&spec.args)
            .current_dir(abs_script.parent().unwrap_or(&scripts_dir))
            .envs(&base_env)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        let res = tokio::time::timeout(Duration::from_secs(180), cmd.output()).await;
        let done_at = Utc::now().to_rfc3339();

        match res {
            Ok(Ok(out)) if out.status.success() => {
                let _ = sqlx::query(
                    "UPDATE tasks SET precache_status = 'ready', precache_error = NULL, updated_at = ? WHERE id = ?",
                )
                .bind(&done_at)
                .bind(&task_id)
                .execute(&pool)
                .await;
                Ok(())
            }
            Ok(Ok(out)) => {
                let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
                let msg = if err.is_empty() {
                    format!("{} exited with {:?}", spec.program, out.status.code())
                } else {
                    err.chars().take(500).collect()
                };
                let _ = sqlx::query(
                    "UPDATE tasks SET precache_status = 'failed', precache_error = ?, updated_at = ? WHERE id = ?",
                )
                .bind(&msg)
                .bind(&done_at)
                .bind(&task_id)
                .execute(&pool)
                .await;
                Err(AppError::Internal(msg))
            }
            Ok(Err(e)) => {
                let msg = format!("Failed to launch {}: {e}", spec.program);
                let _ = sqlx::query(
                    "UPDATE tasks SET precache_status = 'failed', precache_error = ?, updated_at = ? WHERE id = ?",
                )
                .bind(&msg)
                .bind(&done_at)
                .bind(&task_id)
                .execute(&pool)
                .await;
                Err(AppError::Internal(msg))
            }
            Err(_) => {
                let msg = "Pre-cache timed out after 180s".to_string();
                let _ = sqlx::query(
                    "UPDATE tasks SET precache_status = 'failed', precache_error = ?, updated_at = ? WHERE id = ?",
                )
                .bind(&msg)
                .bind(&done_at)
                .bind(&task_id)
                .execute(&pool)
                .await;
                Err(AppError::Internal(msg))
            }
        }
    }
}

const MAX_LOG_LINE_BYTES: usize = 64 * 1024;

/// Lossy UTF-8 async line reader with a 64 KiB per-line cap so arbitrary binary/minified
/// output without newlines never spikes resident memory.
async fn pump_stream<R: tokio::io::AsyncRead + Unpin>(
    reader: R,
    stream_name: &'static str,
    tx: mpsc::Sender<(String, String)>,
) {
    let mut buf_reader = BufReader::new(reader);
    let mut raw = Vec::with_capacity(256);
    loop {
        raw.clear();
        let mut truncated = false;
        let mut got_eof = false;
        loop {
            let chunk = match buf_reader.fill_buf().await {
                Ok(b) if b.is_empty() => {
                    got_eof = true;
                    break;
                }
                Ok(b) => b,
                Err(_) => return,
            };
            if let Some(nl_pos) = chunk.iter().position(|&b| b == b'\n') {
                let take = nl_pos;
                if raw.len() < MAX_LOG_LINE_BYTES {
                    let room = MAX_LOG_LINE_BYTES - raw.len();
                    if take > room {
                        raw.extend_from_slice(&chunk[..room]);
                        truncated = true;
                    } else {
                        raw.extend_from_slice(&chunk[..take]);
                    }
                } else {
                    truncated = true;
                }
                buf_reader.consume(nl_pos + 1);
                break;
            } else {
                let len = chunk.len();
                if raw.len() < MAX_LOG_LINE_BYTES {
                    let room = MAX_LOG_LINE_BYTES - raw.len();
                    if len > room {
                        raw.extend_from_slice(&chunk[..room]);
                        truncated = true;
                    } else {
                        raw.extend_from_slice(chunk);
                    }
                } else {
                    truncated = true;
                }
                buf_reader.consume(len);
            }
        }

        if got_eof && raw.is_empty() && !truncated {
            break;
        }
        while matches!(raw.last(), Some(b'\n' | b'\r')) {
            raw.pop();
        }
        let mut line = String::from_utf8_lossy(&raw).into_owned();
        if truncated {
            line.push_str(" ...[truncated]");
        }
        if tx.send((stream_name.to_string(), line)).await.is_err() {
            break;
        }
        if got_eof {
            break;
        }
    }
}

// SIGCHLD is a wakeup only. WNOWAIT keeps this PID/PGID reserved until the
// lifecycle has finished draining pipes or signalling the process group.
#[cfg(unix)]
async fn observe_child_exit(child: &mut tokio::process::Child) -> std::io::Result<()> {
    use tokio::signal::unix::{signal, SignalKind};

    let pid = child.id().ok_or_else(|| std::io::Error::other("missing child PID"))?;
    let mut changes = signal(SignalKind::child())?;
    loop {
        if child_has_exited(pid)? {
            return Ok(());
        }
        changes.recv().await;
    }
}

#[cfg(unix)]
fn child_has_exited(pid: u32) -> std::io::Result<bool> {
    loop {
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        let result = unsafe {
            libc::waitid(libc::P_PID, pid, &mut info, libc::WEXITED | libc::WNOHANG | libc::WNOWAIT)
        };
        if result == 0 {
            return Ok(unsafe { info.si_pid() } != 0);
        }
        let err = std::io::Error::last_os_error();
        if err.kind() != std::io::ErrorKind::Interrupted {
            return Err(err);
        }
    }
}

#[cfg(not(unix))]
async fn observe_child_exit(child: &mut tokio::process::Child) -> std::io::Result<()> {
    child.wait().await.map(|_| ())
}

#[cfg(unix)]
async fn terminate_child_process_tree(child: &mut tokio::process::Child, pid: Option<u32>) {
    if let Some(p) = pid {
        let pgid = p as libc::pid_t;
        unsafe { libc::killpg(pgid, libc::SIGTERM) };
        // The leader may already have exited while descendants still need escalation.
        tokio::time::sleep(Duration::from_millis(300)).await;
        unsafe { libc::killpg(pgid, libc::SIGKILL) };
    } else {
        let _ = child.start_kill();
    }
    let _ = child.wait().await;
}

#[cfg(not(unix))]
async fn terminate_child_process_tree(child: &mut tokio::process::Child, _pid: Option<u32>) {
    let _ = child.start_kill();
    let _ = child.wait().await;
}

/// Pure function merging same-key multi-account environment variables using per-key or default delimiter.
pub fn merge_env_vars(
    vars: &[EnvVar],
    rules: &[EnvMergeRule],
    default_delimiter: &str,
) -> BTreeMap<String, String> {
    let rule_map: HashMap<&str, &str> = rules
        .iter()
        .map(|r| (r.key.as_str(), r.delimiter.as_str()))
        .collect();

    let mut grouped: BTreeMap<String, Vec<&str>> = BTreeMap::new();
    for v in vars {
        if v.enabled != 0 {
            grouped.entry(v.key.clone()).or_default().push(v.value.as_str());
        }
    }

    let mut out = BTreeMap::new();
    for (key, vals) in grouped {
        let delim = rule_map
            .get(key.as_str())
            .copied()
            .unwrap_or(default_delimiter);
        let decoded_delim = decode_delimiter(delim);
        out.insert(key, vals.join(&decoded_delim));
    }
    out
}

pub fn decode_delimiter(raw: &str) -> String {
    match raw {
        "\\n" => "\n".to_string(),
        "\\t" => "\t".to_string(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_env(key: &str, value: &str, enabled: i64) -> EnvVar {
        EnvVar {
            id: uuid::Uuid::new_v4().to_string(),
            key: key.to_string(),
            value: value.to_string(),
            remark: String::new(),
            enabled,
            sort_order: 0,
            created_at: String::new(),
            updated_at: String::new(),
        }
    }

    #[test]
    fn merges_multi_account_envs_with_custom_and_default_delimiters() {
        let vars = vec![
            mk_env("JD_COOKIE", "pt_key=a;", 1),
            mk_env("JD_COOKIE", "pt_key=b;", 1),
            mk_env("JD_COOKIE", "pt_key=disabled;", 0),
            mk_env("BILI_SESS", "s1", 1),
            mk_env("BILI_SESS", "s2", 1),
        ];
        let rules = vec![EnvMergeRule {
            key: "BILI_SESS".to_string(),
            delimiter: "\\n".to_string(),
        }];

        let merged = merge_env_vars(&vars, &rules, "&");
        assert_eq!(merged.get("JD_COOKIE").unwrap(), "pt_key=a;&pt_key=b;");
        assert_eq!(merged.get("BILI_SESS").unwrap(), "s1\ns2");
    }

    #[tokio::test]
    async fn pump_stream_preserves_empty_lines_and_truncates_oversized_lines() {
        let mut payload = Vec::new();
        payload.extend_from_slice(b"first\n\n");
        payload.extend(std::iter::repeat_n(b'A', MAX_LOG_LINE_BYTES + 1024));
        payload.extend_from_slice(b"\nlast");

        let (tx, mut rx) = mpsc::channel(16);
        pump_stream(std::io::Cursor::new(payload), "stdout", tx).await;

        let mut lines = Vec::new();
        while let Some((_, line)) = rx.recv().await {
            lines.push(line);
        }
        assert_eq!(lines.len(), 4);
        assert_eq!(lines[0], "first");
        assert_eq!(lines[1], "");
        assert!(lines[2].ends_with(" ...[truncated]"));
        assert!(lines[2].len() <= MAX_LOG_LINE_BYTES + 20);
        assert_eq!(lines[3], "last");
    }
}
