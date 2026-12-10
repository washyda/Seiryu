use super::journal::{Journal, recover_locked};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::ErrorKind;
use std::path::Path;

use chrono::Utc;
use sqlx::{SqliteConnection, SqlitePool};

use crate::api::system::resolve_default_timeout;
use crate::config::AppConfig;
use crate::core::parser::{ScriptMetadata, normalize_existing_script_path, parse_script_metadata};
use crate::core::runner::TaskRunner;
use crate::core::runtime::detect_runtime;
use crate::error::{AppError, AppResult};

#[derive(Debug)]
pub(super) struct StagedSync {
    dir: tempfile::TempDir,
    files: Vec<(String, Option<ScriptMetadata>)>,
}

impl StagedSync {
    pub(super) fn new(config: &AppConfig) -> AppResult<Self> {
        let root = config.scripts_dir();
        fs::create_dir_all(&root)?;
        let dir = tempfile::Builder::new()
            .prefix(".seiryu-stage-")
            .tempdir_in(root)?;
        fs::File::create_new(dir.path().join(".seiryu-staging-v1"))?;
        Ok(Self {
            dir,
            files: Vec::new(),
        })
    }

    pub(super) async fn add(
        &mut self,
        path: String,
        bytes: &[u8],
        runnable: bool,
    ) -> AppResult<()> {
        let metadata = if runnable {
            let text = std::str::from_utf8(bytes)
                .map_err(|e| AppError::BadRequest(format!("读取订阅脚本 {path} 失败: {e}")))?;
            Some(parse_script_metadata(text))
        } else {
            None
        };
        tokio::fs::write(self.dir.path().join(self.files.len().to_string()), bytes).await?;
        self.files.push((path, metadata));
        Ok(())
    }
}

// Bootstrap holds the exclusive instance lock. An unmarked legacy .sync-* directory
// cannot be distinguished from user data and is deliberately left alone.
pub(crate) fn cleanup_abandoned_staging(root: &Path) -> AppResult<()> {
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let Some(suffix) = name.strip_prefix(".seiryu-stage-") else {
            continue;
        };
        if suffix.len() != 6
            || !suffix.bytes().all(|c| c.is_ascii_alphanumeric())
            || !entry.file_type()?.is_dir()
        {
            continue;
        }
        let dir = entry.path();
        match fs::symlink_metadata(dir.join(".seiryu-staging-v1")) {
            Ok(marker) if marker.is_file() && marker.len() == 0 => fs::remove_dir_all(dir)?,
            Err(e) if e.kind() == ErrorKind::NotFound && fs::read_dir(&dir)?.next().is_none() => {
                fs::remove_dir(dir)?
            }
            Err(e) if e.kind() != ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
    }
    Ok(())
}

pub(super) struct PublishedSync {
    pub tasks: Vec<(String, String, String)>,
    removed: Vec<String>,
}

impl PublishedSync {
    pub(super) async fn cleanup_removed(&self, runner: &TaskRunner, config: &AppConfig) {
        for id in &self.removed {
            let _ = runner.kill_task(id).await;
            let _ = tokio::fs::remove_dir_all(config.logs_dir().join(id)).await;
        }
    }
}

pub(crate) async fn recover_publications(pool: &SqlitePool, root: &Path) -> AppResult<()> {
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    recover_locked(&mut tx, root).await?;
    tx.commit().await?;
    Ok(())
}

pub(super) async fn publish(
    pool: &SqlitePool,
    config: &AppConfig,
    id: &str,
    staged: StagedSync,
    deleting: bool,
) -> AppResult<PublishedSync> {
    let default_timeout = resolve_default_timeout(pool).await;
    // Serialize ownership checks and manifest updates, including across subscriptions.
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    let root = config.scripts_dir();
    recover_locked(&mut tx, &root).await?;
    let exists: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM subscriptions WHERE id = ?)")
            .bind(id)
            .fetch_one(&mut *tx)
            .await?;
    if !exists {
        return Err(AppError::NotFound(format!("Subscription not found: {id}")));
    }
    let previous: Vec<String> =
        sqlx::query_scalar("SELECT rel_path FROM subscription_files WHERE subscription_id = ?")
            .bind(id)
            .fetch_all(&mut *tx)
            .await?;
    let owned_paths: HashSet<_> = previous.iter().collect();
    let mut old_tasks: HashMap<String, String> = sqlx::query_as::<_, (String, String)>(
        "SELECT script_path, id FROM tasks WHERE subscription_id = ?",
    )
    .bind(id)
    .fetch_all(&mut *tx)
    .await?
    .into_iter()
    .collect();
    let now = Utc::now().to_rfc3339();
    let mut tasks = Vec::new();
    let mut skipped = Vec::new();
    let mut installs = Vec::new();
    let mut new_paths = HashSet::new();

    for (index, (path, metadata)) in staged.files.iter().enumerate() {
        let owned_elsewhere: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM subscription_files WHERE rel_path = ? AND subscription_id <> ?)
                 OR EXISTS(SELECT 1 FROM tasks WHERE script_path = ? AND subscription_id <> ?)",
        ).bind(path).bind(id).bind(path).bind(id).fetch_one(&mut *tx).await?;
        if owned_elsewhere {
            return Err(AppError::Conflict(format!(
                "脚本路径已被其他订阅占用: {path}"
            )));
        }
        let manual: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM tasks WHERE script_path = ? AND subscription_id IS NULL)",
        )
        .bind(path)
        .fetch_one(&mut *tx)
        .await?;
        if manual {
            skipped.push(path.as_str());
            continue;
        }
        if !owned_paths.contains(path) && !old_tasks.contains_key(path) {
            match root.join(path).symlink_metadata() {
                Ok(meta) if !meta.is_dir() => {
                    skipped.push(path.as_str());
                    continue;
                }
                Err(e) if !matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
                    return Err(e.into());
                }
                _ => {}
            }
        }
        if !new_paths.insert(path.as_str()) {
            return Err(AppError::Conflict(format!(
                "订阅包含重复的脚本路径: {path}"
            )));
        }
        if let Some(meta) = metadata {
            let runtime = detect_runtime(path);
            let task_id =
                upsert_task(&mut tx, id, path, &runtime, meta, default_timeout, &now).await?;
            old_tasks.remove(path);
            tasks.push((task_id, path.clone(), runtime));
        }
        installs.push((path.clone(), Some(index)));
    }

    sqlx::query("DELETE FROM subscription_files WHERE subscription_id = ?")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    for path in &new_paths {
        sqlx::query("INSERT INTO subscription_files (subscription_id, rel_path) VALUES (?, ?)")
            .bind(id)
            .bind(path)
            .execute(&mut *tx)
            .await?;
    }
    let mut removed = Vec::new();
    for (path, task_id) in old_tasks {
        // Older databases can contain two manifests for the same task. Preserve its history
        // if the owner is removed while another subscription still references the file.
        let remaining: Option<String> = sqlx::query_scalar(
            "SELECT subscription_id FROM subscription_files WHERE rel_path = ? AND subscription_id <> ? ORDER BY subscription_id LIMIT 1",
        ).bind(&path).bind(id).fetch_optional(&mut *tx).await?;
        if let Some(owner) = remaining {
            sqlx::query("UPDATE tasks SET subscription_id = ? WHERE id = ?")
                .bind(owner)
                .bind(task_id)
                .execute(&mut *tx)
                .await?;
        } else {
            sqlx::query("DELETE FROM tasks WHERE id = ?")
                .bind(&task_id)
                .execute(&mut *tx)
                .await?;
            removed.push(task_id);
        }
    }

    if deleting {
        sqlx::query("DELETE FROM subscriptions WHERE id = ?")
            .bind(id)
            .execute(&mut *tx)
            .await?;
    } else {
        let mut log = format!(
            "同步完成：{} 个文件，{} 个定时任务",
            installs.len(),
            tasks.len()
        );
        if !skipped.is_empty() {
            log.push_str(&format!(
                "；跳过与本地文件或手动任务冲突的路径：{}",
                skipped.join(", ")
            ));
        }
        sqlx::query("UPDATE subscriptions SET status = 'success', last_sync_at = ?, last_log = ?, updated_at = ? WHERE id = ?")
            .bind(&now).bind(log).bind(&now).bind(id).execute(&mut *tx).await?;
    }

    let mut changes = Vec::new();
    for path in previous {
        if new_paths.contains(path.as_str()) {
            continue;
        }
        let referenced: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM subscription_files WHERE rel_path = ?) OR EXISTS(SELECT 1 FROM tasks WHERE script_path = ?)",
        ).bind(&path).bind(&path).fetch_one(&mut *tx).await?;
        if !referenced {
            let safe = normalize_existing_script_path(&path)?;
            changes.push((safe, None));
        }
    }
    changes.extend(installs);
    commit_files(pool, tx, root, staged.dir, changes, true).await?;
    Ok(PublishedSync { tasks, removed })
}

pub(crate) async fn delete_script_file(
    pool: &SqlitePool,
    config: &AppConfig,
    rel: String,
) -> AppResult<Option<String>> {
    let root = config.scripts_dir();
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    recover_locked(&mut tx, &root).await?;
    let task_id = sqlx::query_scalar("DELETE FROM tasks WHERE script_path = ? RETURNING id")
        .bind(&rel)
        .fetch_optional(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM subscription_files WHERE rel_path = ?")
        .bind(&rel)
        .execute(&mut *tx)
        .await?;
    let stage = StagedSync::new(config)?;
    commit_files(pool, tx, root, stage.dir, vec![(rel, None)], false).await?;
    Ok(task_id)
}

async fn commit_files(
    pool: &SqlitePool,
    mut tx: sqlx::Transaction<'static, sqlx::Sqlite>,
    root: std::path::PathBuf,
    stage: tempfile::TempDir,
    changes: Vec<(String, Option<usize>)>,
    prune: bool,
) -> AppResult<()> {
    let generation = uuid::Uuid::new_v4();
    sqlx::query("INSERT INTO subscription_publication (singleton, publication_id) VALUES (1, ?) ON CONFLICT(singleton) DO UPDATE SET publication_id = excluded.publication_id")
        .bind(generation.to_string()).execute(&mut *tx).await?;
    let pool = pool.clone();
    // Once files start moving, finish publication even if the initiating request disappears.
    tokio::spawn(async move {
        let mut journal = Journal::activate(&root, stage, generation)?;
        for (path, source) in changes {
            if let Err(error) = journal.apply(&root, &path, source, prune) {
                journal.abort(&root)?;
                return Err(error);
            }
        }
        let committed = tx.commit().await;
        let cleanup = recover_publications(&pool, &root).await;
        if let Err(error) = committed {
            cleanup?;
            return Err(error.into());
        }
        if let Err(error) = cleanup {
            tracing::warn!(%error, "Committed publication journal will be retired on next sync or startup");
        }
        Ok(())
    })
    .await
    .map_err(|e| AppError::Internal(e.to_string()))??;
    Ok(())
}

async fn upsert_task(
    conn: &mut SqliteConnection,
    subscription: &str,
    path: &str,
    runtime: &str,
    meta: &ScriptMetadata,
    default_timeout: i64,
    now: &str,
) -> AppResult<String> {
    let name = meta
        .name
        .as_deref()
        .or_else(|| Path::new(path).file_stem()?.to_str())
        .unwrap_or(path);
    let id = sqlx::query_scalar(
        "INSERT INTO tasks (id, name, script_path, runtime, cron_expr, enabled, subscription_id, cron_locked, timeout_secs, precache_status, created_at, updated_at)
         VALUES (?, ?, ?, ?, ?, 1, ?, 0, ?, 'idle', ?, ?)
         ON CONFLICT(script_path) DO UPDATE SET
             runtime = excluded.runtime,
             name = CASE WHEN tasks.cron_locked = 1 THEN tasks.name ELSE COALESCE(?, tasks.name) END,
             cron_expr = CASE WHEN tasks.cron_locked = 1 THEN tasks.cron_expr ELSE COALESCE(?, tasks.cron_expr) END,
             timeout_secs = CASE WHEN tasks.cron_locked = 1 THEN tasks.timeout_secs ELSE COALESCE(?, tasks.timeout_secs) END,
             updated_at = excluded.updated_at
         WHERE tasks.subscription_id = excluded.subscription_id
         RETURNING id",
    ).bind(uuid::Uuid::now_v7().to_string()).bind(name).bind(path).bind(runtime).bind(&meta.cron)
        .bind(subscription).bind(meta.timeout_secs.unwrap_or(default_timeout)).bind(now).bind(now)
        .bind(&meta.name).bind(&meta.cron).bind(meta.timeout_secs).fetch_one(conn).await?;
    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_cleans_only_abandoned_owned_stages() {
        let temp = tempfile::tempdir().unwrap();
        let mut config = AppConfig::from_env();
        config.data_dir = temp.path().into();
        let root = config.scripts_dir();
        let abandoned = StagedSync::new(&config).unwrap().dir.keep();
        fs::write(abandoned.join("0"), b"download").unwrap();
        let unrelated = root.join(".seiryu-stage-ABC123");
        fs::create_dir(&unrelated).unwrap();
        fs::write(unrelated.join("0"), b"local").unwrap();
        cleanup_abandoned_staging(&root).unwrap();
        assert!(!abandoned.exists());
        assert!(unrelated.join("0").exists());
    }

    #[tokio::test]
    async fn overlapping_publishers_and_failed_installs_preserve_the_original_run() {
        let tmp = tempfile::tempdir().unwrap();
        let mut config = AppConfig::from_env();
        config.data_dir = tmp.path().to_owned();
        let pool = crate::db::init_db(&config.db_path()).await.unwrap();
        for id in ["a", "b"] {
            sqlx::query("INSERT INTO subscriptions (id,name,url,created_at,updated_at) VALUES (?,?, 'https://example.org/repo','now','now')")
                .bind(id).bind(id).execute(&pool).await.unwrap();
        }
        let path = "repo/job.sh";
        let mut a = StagedSync::new(&config).unwrap();
        a.add(path.into(), b"echo original", true).await.unwrap();
        let mut b = StagedSync::new(&config).unwrap();
        b.add(path.into(), b"echo original", true).await.unwrap();
        let (a, b) = tokio::join!(
            publish(&pool, &config, "a", a, false),
            publish(&pool, &config, "b", b, false),
        );
        let (owner, other, result) = match (a, b) {
            (Ok(result), Err(AppError::Conflict(_))) => ("a", "b", result),
            (Err(AppError::Conflict(_)), Ok(result)) => ("b", "a", result),
            _ => panic!("exactly one subscription must own the path"),
        };
        let task_id = &result.tasks[0].0;
        sqlx::query("INSERT INTO task_runs (id,task_id,trigger_type,status,started_at,log_path) VALUES ('history',?,'manual','success','now','test.log')")
            .bind(task_id).execute(&pool).await.unwrap();

        let mut next = StagedSync::new(&config).unwrap();
        next.add(path.into(), b"echo replacement", true)
            .await
            .unwrap();
        next.add("repo/new.sh".into(), b"echo new", true)
            .await
            .unwrap();
        next.add("repo/blocked.json".into(), b"{}", false)
            .await
            .unwrap();
        fs::create_dir(config.scripts_dir().join("repo/blocked.json")).unwrap();
        assert!(matches!(
            publish(&pool, &config, owner, next, false).await,
            Err(AppError::Conflict(_))
        ));
        assert_eq!(
            fs::read(config.scripts_dir().join(path)).unwrap(),
            b"echo original"
        );
        assert!(!config.scripts_dir().join("repo/new.sh").exists());
        let task_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM tasks")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(task_count, 1);
        let manifest: Vec<String> = sqlx::query_scalar("SELECT rel_path FROM subscription_files")
            .fetch_all(&pool)
            .await
            .unwrap();
        assert_eq!(manifest, [path]);

        // Emulate a pre-fix database where both manifests reference one task.
        sqlx::query("INSERT INTO subscription_files VALUES (?,?)")
            .bind(other)
            .bind(path)
            .execute(&pool)
            .await
            .unwrap();
        publish(
            &pool,
            &config,
            owner,
            StagedSync::new(&config).unwrap(),
            true,
        )
        .await
        .unwrap();
        let retained: String = sqlx::query_scalar("SELECT t.subscription_id FROM tasks t JOIN task_runs r ON t.id=r.task_id WHERE r.id='history' AND t.id=?")
            .bind(task_id).fetch_one(&pool).await.unwrap();
        assert_eq!(retained, other);
        assert!(config.scripts_dir().join(path).is_file());
    }
}
