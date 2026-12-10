// Recover Linux task process groups before enabling the scheduler. A pidfd pins a
// specific process across /proc reads and signalling, even if its PID is reused.
use std::collections::HashSet;
use std::fs;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::fs::MetadataExt;
use std::time::{Duration, Instant};

use sqlx::SqlitePool;

use crate::error::{AppError, AppResult};

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Process {
    pid: i32,
    group: i32,
    start: u64,
}

fn stat(pid: i32) -> io::Result<(Process, u8)> {
    let data = fs::read(format!("/proc/{pid}/stat"))?;
    // comm is enclosed in parentheses and may itself contain spaces or ')'.
    let end = data
        .iter()
        .rposition(|&c| c == b')')
        .ok_or_else(|| io::Error::other("invalid proc stat"))?;
    let fields: Vec<_> = data[end + 1..]
        .split(|c| c.is_ascii_whitespace())
        .filter(|v| !v.is_empty())
        .collect();
    let field = |n| {
        fields
            .get(n)
            .copied()
            .and_then(|v| std::str::from_utf8(v).ok())
            .ok_or_else(|| io::Error::other("invalid proc stat field"))
    };
    let group = field(2)?.parse().map_err(io::Error::other)?;
    let start = field(19)?.parse().map_err(io::Error::other)?;
    Ok((Process { pid, group, start }, field(0)?.as_bytes()[0]))
}

pub(crate) fn identity(pid: u32) -> io::Result<String> {
    let (p, _) = stat(pid as i32)?;
    Ok(format!(
        "{}:{}",
        fs::read_to_string("/proc/sys/kernel/random/boot_id")?.trim(),
        p.start
    ))
}

fn disappeared(e: &io::Error) -> bool {
    e.kind() == io::ErrorKind::NotFound || e.raw_os_error() == Some(libc::ESRCH)
}

fn members(group: Option<i32>) -> io::Result<Vec<(Process, u8)>> {
    let mut result = Vec::new();
    for entry in fs::read_dir("/proc")? {
        let entry = entry?;
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|s| s.parse::<i32>().ok())
        else {
            continue;
        };
        // Without a recorded PID (crash during spawn), search our own processes.
        if group.is_none() {
            match entry.metadata() {
                Ok(meta) if meta.uid() != unsafe { libc::geteuid() } => continue,
                Err(e) if disappeared(&e) => continue,
                Err(e) => return Err(e),
                _ => {}
            }
        }
        match stat(pid) {
            Ok((p, state))
                if p.group > 1
                    && p.group != unsafe { libc::getpgrp() }
                    && group.is_none_or(|g| p.group == g)
                    && !matches!(state, b'Z' | b'X') =>
            {
                result.push((p, state))
            }
            Ok(_) => {}
            Err(e) if disappeared(&e) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(result)
}

fn has_run_marker(pid: i32, run: &str, task: &str) -> io::Result<bool> {
    let env = match fs::read(format!("/proc/{pid}/environ")) {
        Ok(env) => env,
        Err(e) if disappeared(&e) || e.kind() == io::ErrorKind::PermissionDenied => {
            return Ok(false);
        }
        Err(e) => return Err(e),
    };
    let mut vars = env.split(|&b| b == 0);
    Ok(vars.clone().any(|v| v == run.as_bytes()) && vars.any(|v| v == task.as_bytes()))
}

fn signal(p: Process, sig: i32) -> io::Result<()> {
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, p.pid, 0) };
    if fd < 0 {
        let e = io::Error::last_os_error();
        return if disappeared(&e) { Ok(()) } else { Err(e) };
    }
    let fd = unsafe { OwnedFd::from_raw_fd(fd as i32) };
    match stat(p.pid) {
        Ok((current, _)) if current != p => return Ok(()),
        Err(e) if disappeared(&e) => return Ok(()),
        Err(e) => return Err(e),
        _ => {}
    }
    let rc = unsafe {
        libc::syscall(
            libc::SYS_pidfd_send_signal,
            fd.as_raw_fd(),
            sig,
            std::ptr::null::<libc::siginfo_t>(),
            0,
        )
    };
    if rc < 0 {
        let e = io::Error::last_os_error();
        if !disappeared(&e) {
            return Err(e);
        }
    }
    Ok(())
}

fn stop_run(
    run: &str,
    task: &str,
    pid: Option<i32>,
    saved: Option<&str>,
    boot: &str,
) -> io::Result<()> {
    let run = format!("SEIRYU_RUN_ID={run}");
    let task = format!("SEIRYU_TASK_ID={task}");
    let mut group = pid;
    let mut known = HashSet::new();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let snapshot = members(group)?;
        let mut witness = None;
        for (p, _) in &snapshot {
            if known.contains(p)
                || (Some(p.pid) == pid
                    && saved.is_some_and(|id| id == format!("{boot}:{}", p.start)))
                || has_run_marker(p.pid, &run, &task)?
            {
                witness = Some(p.group);
                break;
            }
        }
        let Some(pgid) = witness else {
            // A surviving child can discard the inherited environment after its
            // leader exits. A numeric PGID alone cannot authorize a signal.
            if !snapshot.is_empty()
                && saved.is_some_and(|id| id.split_once(':').is_some_and(|(old, _)| old == boot))
                && !snapshot.iter().any(|(p, _)| Some(p.pid) == pid)
            {
                return Err(io::Error::other(format!(
                    "Cannot verify surviving group {pid:?} for {run}; wait for it to exit before restarting"
                )));
            }
            return Ok(());
        };
        group = Some(pgid);
        let live: Vec<_> = snapshot
            .into_iter()
            .filter(|(p, _)| p.group == pgid)
            .collect();
        // Freeze the group before killing it so a still-running member cannot
        // fork an unobserved child after the last enumeration.
        let frozen = live
            .iter()
            .all(|(p, s)| known.contains(p) && matches!(s, b'T' | b't'));
        for (p, _) in live {
            signal(p, if frozen { libc::SIGKILL } else { libc::SIGSTOP })?;
            known.insert(p);
        }
        if Instant::now() >= deadline {
            return Err(io::Error::other(format!(
                "task process group {pgid} did not exit"
            )));
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

pub(crate) async fn stop_interrupted(pool: &SqlitePool) -> AppResult<()> {
    let rows: Vec<(String, String, Option<i32>, Option<String>)> = sqlx::query_as(
        "SELECT id, task_id, pid, process_identity FROM task_runs WHERE status = 'running'",
    )
    .fetch_all(pool)
    .await?;
    if rows.is_empty() {
        return Ok(());
    }
    tokio::task::spawn_blocking(move || -> io::Result<()> {
        let boot = fs::read_to_string("/proc/sys/kernel/random/boot_id")?;
        for (run, task, pid, saved) in rows {
            stop_run(&run, &task, pid, saved.as_deref(), boot.trim())?;
        }
        Ok(())
    })
    .await
    .map_err(|e| AppError::Internal(e.to_string()))??;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::process::CommandExt;

    #[test]
    fn stale_pid_is_left_alone_and_matching_group_is_stopped() {
        let mut child = std::process::Command::new("sleep")
            .arg("60")
            .env("SEIRYU_RUN_ID", "test-original")
            .env("SEIRYU_TASK_ID", "test-task")
            .process_group(0)
            .spawn()
            .unwrap();
        let pid = Some(child.id() as i32);
        let boot = fs::read_to_string("/proc/sys/kernel/random/boot_id").unwrap();
        stop_run(
            "stale-run",
            "other-task",
            pid,
            Some("different-boot:1"),
            boot.trim(),
        )
        .unwrap();
        assert!(child.try_wait().unwrap().is_none());
        stop_run("test-original", "test-task", pid, None, boot.trim()).unwrap();
        assert!(!child.wait().unwrap().success());
    }
}
