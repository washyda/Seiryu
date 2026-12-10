// The SQLite writer lock serializes activation, rollback and retirement of journals.
// Every undo record is installed before its filesystem operation and removed only
// after its inverse succeeds. Recovery can therefore itself be interrupted.
use std::fs;
use std::io::{ErrorKind, Result as IoResult};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sqlx::SqliteConnection;
use uuid::Uuid;

use crate::core::parser::normalize_existing_script_path;
use crate::error::{AppError, AppResult};

const ACTIVE: &str = ".seiryu-publish-";
const RETIRED: &str = ".seiryu-gc-";

#[derive(Serialize, Deserialize)]
enum Undo {
    RestoreFile(PathBuf),
    RemoveFile(PathBuf),
    RestoreDir(PathBuf),
    RemoveDir(PathBuf),
}

pub(super) struct Journal {
    dir: PathBuf,
    records: usize,
}

fn ignore_missing(result: IoResult<()>) -> IoResult<()> {
    match result {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

impl Journal {
    pub fn activate(root: &Path, stage: tempfile::TempDir, id: Uuid) -> AppResult<Self> {
        fs::create_dir(stage.path().join("undo"))?;
        let dir = root.join(format!("{ACTIVE}{id}"));
        fs::rename(stage.path(), &dir)?;
        Ok(Self { dir, records: 0 })
    }

    pub fn abort(&self, root: &Path) -> AppResult<()> {
        rollback(root, &self.dir)?;
        // All records have been undone; an interruption during retirement is harmless.
        retire(&self.dir)?;
        Ok(())
    }

    fn record(&mut self, undo: Undo) -> AppResult<usize> {
        let index = self.records;
        let tmp = self.dir.join("next");
        fs::write(
            &tmp,
            serde_json::to_vec(&undo).map_err(std::io::Error::other)?,
        )?;
        fs::rename(tmp, self.dir.join("undo").join(index.to_string()))?;
        self.records += 1;
        Ok(index)
    }

    pub fn apply(
        &mut self,
        root: &Path,
        path: &str,
        source: Option<usize>,
        prune: bool,
    ) -> AppResult<()> {
        let rel = Path::new(path);
        let mut parent = PathBuf::new();
        for part in rel.parent().into_iter().flat_map(Path::components) {
            parent.push(part);
            let dir = root.join(&parent);
            match fs::symlink_metadata(&dir) {
                Ok(meta) if meta.is_dir() => {}
                Ok(_) => {
                    return Err(AppError::Conflict(format!(
                        "脚本目录不可用: {}",
                        dir.display()
                    )));
                }
                Err(e) if e.kind() == ErrorKind::NotFound => {
                    if source.is_none() {
                        return Ok(());
                    }
                    self.record(Undo::RemoveDir(parent.clone()))?;
                    fs::create_dir(dir)?;
                }
                Err(e) => return Err(e.into()),
            }
        }

        let target = root.join(rel);
        let source = source.map(|index| self.dir.join(index.to_string()));
        match target.symlink_metadata() {
            Ok(meta) if meta.is_file() || meta.is_symlink() => {
                if let Some(file) = source.as_ref().filter(|_| meta.is_file()) {
                    fs::set_permissions(file, meta.permissions())?;
                }
                let n = self.record(Undo::RestoreFile(rel.into()))?;
                fs::rename(&target, self.dir.join(format!("backup-{n}")))?;
            }
            Ok(_) => return Err(AppError::Conflict(format!("脚本路径已被目录占用: {path}"))),
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        if let Some(source) = source {
            self.record(Undo::RemoveFile(rel.into()))?;
            fs::rename(source, target)?;
        } else if prune {
            while !parent.as_os_str().is_empty() {
                let dir = root.join(&parent);
                if fs::read_dir(&dir)?.next().is_some() {
                    break;
                }
                self.record(Undo::RestoreDir(parent.clone()))?;
                fs::remove_dir(dir)?;
                parent.pop();
            }
        }
        Ok(())
    }
}

fn rollback(root: &Path, stage: &Path) -> AppResult<()> {
    let mut entries = Vec::new();
    for entry in fs::read_dir(stage.join("undo"))? {
        let entry = entry?;
        let n: usize =
            entry.file_name().to_string_lossy().parse().map_err(|e| {
                AppError::Internal(format!("Invalid publication journal entry: {e}"))
            })?;
        entries.push((n, entry.path()));
    }
    entries.sort_unstable_by_key(|(n, _)| std::cmp::Reverse(*n));
    for (n, record) in entries {
        let undo: Undo =
            serde_json::from_slice(&fs::read(&record)?).map_err(std::io::Error::other)?;
        let rel = match &undo {
            Undo::RestoreFile(p)
            | Undo::RemoveFile(p)
            | Undo::RestoreDir(p)
            | Undo::RemoveDir(p) => p,
        };
        let target = root.join(normalize_existing_script_path(&rel.to_string_lossy())?);
        match undo {
            Undo::RestoreFile(_) => {
                let backup = stage.join(format!("backup-{n}"));
                match backup.symlink_metadata() {
                    Ok(_) => fs::rename(backup, target)?,
                    Err(e) if e.kind() == ErrorKind::NotFound => {}
                    Err(e) => return Err(e.into()),
                }
            }
            Undo::RemoveFile(_) => ignore_missing(fs::remove_file(target))?,
            Undo::RestoreDir(_) => match fs::create_dir(&target) {
                Err(e) if e.kind() == ErrorKind::AlreadyExists && target.is_dir() => {}
                result => result?,
            },
            Undo::RemoveDir(_) => ignore_missing(fs::remove_dir(target))?,
        }
        fs::remove_file(record)?;
    }
    Ok(())
}

fn retire(dir: &Path) -> IoResult<()> {
    let name = dir.file_name().unwrap().to_string_lossy();
    let garbage = dir.with_file_name(format!("{RETIRED}{}", &name[ACTIVE.len()..]));
    fs::rename(dir, &garbage)?;
    fs::remove_dir_all(garbage)
}

pub(super) async fn recover_locked(conn: &mut SqliteConnection, root: &Path) -> AppResult<()> {
    let committed: Option<String> = sqlx::query_scalar(
        "SELECT publication_id FROM subscription_publication WHERE singleton = 1",
    )
    .fetch_optional(conn)
    .await?;
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let Some((id, retired)) = name
            .strip_prefix(ACTIVE)
            .map(|id| (id, false))
            .or_else(|| name.strip_prefix(RETIRED).map(|id| (id, true)))
        else {
            continue;
        };
        if Uuid::parse_str(id).is_err() || !entry.file_type()?.is_dir() {
            continue;
        }
        if retired {
            ignore_missing(fs::remove_dir_all(entry.path()))?;
        } else {
            if committed.as_deref() != Some(id) {
                rollback(root, &entry.path())?;
            }
            retire(&entry.path())?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::subscriptions::recover_publications;

    #[tokio::test]
    async fn restart_selects_the_committed_files() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("scripts");
        fs::create_dir_all(root.join("jobs")).unwrap();
        let db = temp.path().join("db.sqlite");
        let pool = crate::db::init_db(&db).await.unwrap();
        for committed in [false, true] {
            fs::write(root.join("jobs/old.sh"), "old").unwrap();
            fs::write(root.join("replace.sh"), "original").unwrap();
            let id = Uuid::new_v4();
            let stage = tempfile::tempdir_in(&root).unwrap();
            fs::write(stage.path().join("0"), "replacement").unwrap();
            fs::write(stage.path().join("1"), "new").unwrap();
            let mut tx = pool.begin_with("BEGIN IMMEDIATE").await.unwrap();
            sqlx::query("INSERT OR REPLACE INTO subscription_publication VALUES (1, ?)")
                .bind(id.to_string())
                .execute(&mut *tx)
                .await
                .unwrap();
            let mut journal = Journal::activate(&root, stage, id).unwrap();
            journal.apply(&root, "jobs/old.sh", None, true).unwrap();
            journal.apply(&root, "replace.sh", Some(0), true).unwrap();
            journal.apply(&root, "fresh/new.sh", Some(1), true).unwrap();
            if committed {
                tx.commit().await.unwrap();
            } else {
                tx.rollback().await.unwrap();
            }
            // Re-open the database with only the on-disk journal available.
            let restarted = crate::db::init_db(&db).await.unwrap();
            recover_publications(&restarted, &root).await.unwrap();
            recover_publications(&restarted, &root).await.unwrap();
            assert_eq!(root.join("jobs/old.sh").exists(), !committed);
            assert_eq!(root.join("fresh/new.sh").exists(), committed);
            let expected = if committed { "replacement" } else { "original" };
            assert_eq!(
                fs::read_to_string(root.join("replace.sh")).unwrap(),
                expected
            );
            assert!(!journal.dir.exists());
        }
    }
}
