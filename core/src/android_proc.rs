#![cfg(target_os = "android")]

use std::fs::{self, OpenOptions};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};

use serde::Serialize;

use crate::error::{CoreError, ErrorCode};

#[derive(Debug, Clone, Serialize)]
pub struct AndroidSpawnResult {
    pub pid: u32,
    pub working_dir: String,
    pub pdeathsig_armed: bool,
}

/// Spawns Node.js on Android with `PR_SET_PDEATHSIG(SIGTERM)` armed in the child
/// before `exec`. This guarantees that even on Android 10 (API 29) where LMK may
/// SIGKILL only the app process without tearing down the process group, the kernel
/// delivers `SIGTERM` to Node so no orphan listener leaks.
pub fn spawn_protected_node(
    node_exe: &str,
    working_dir: &str,
    args: &[String],
    env_pairs: &[(String, String)],
    log_file_path: &str,
) -> Result<AndroidSpawnResult, CoreError> {
    let wd = Path::new(working_dir);
    if !wd.is_dir() {
        return Err(CoreError::new(
            ErrorCode::MissingConfig,
            format!("工作目录不存在: {working_dir}"),
        ));
    }
    if let Some(parent) = Path::new(log_file_path).parent() {
        let _ = fs::create_dir_all(parent);
    }
    let out_log = OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_file_path)
        .map_err(|e| CoreError::new(ErrorCode::IoError, format!("打开日志文件失败: {e}")))?;
    let err_log = out_log
        .try_clone()
        .map_err(|e| CoreError::new(ErrorCode::IoError, format!("复制日志句柄失败: {e}")))?;

    let parent_pid = unsafe { libc::getpid() };

    let mut cmd = Command::new(node_exe);
    cmd.current_dir(wd)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::from(out_log))
        .stderr(Stdio::from(err_log));
    for (k, v) in env_pairs {
        cmd.env(k, v);
    }

    // SAFETY: pre_exec runs between fork and exec in the child; prctl and getppid are async-signal-safe.
    unsafe {
        cmd.pre_exec(move || {
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
            // Close race window: if parent already died before prctl armed, exit immediately.
            if libc::getppid() != parent_pid {
                libc::_exit(0);
            }
            Ok(())
        });
    }

    let child = cmd
        .spawn()
        .map_err(|e| CoreError::new(ErrorCode::IoError, format!("启动本机 Node 失败: {e}")))?;

    Ok(AndroidSpawnResult {
        pid: child.id(),
        working_dir: working_dir.to_string(),
        pdeathsig_armed: true,
    })
}

/// Checks whether `pid` is still alive and its `/proc/<pid>/cwd` matches `expected_working_dir`.
pub fn is_process_owned(pid: u32, expected_working_dir: &str) -> bool {
    let proc_cwd = format!("/proc/{pid}/cwd");
    match fs::read_link(&proc_cwd) {
        Ok(actual) => {
            let exp = fs::canonicalize(expected_working_dir)
                .unwrap_or_else(|_| Path::new(expected_working_dir).to_path_buf());
            actual == exp
        }
        Err(_) => false,
    }
}

/// Sends SIGTERM (graceful) or SIGKILL (user-confirmed force stop) ONLY after verifying
/// `/proc/<pid>/cwd` ownership so PID reuse can never kill an unrelated process.
pub fn signal_owned_process(
    pid: u32,
    expected_working_dir: &str,
    force_kill: bool,
) -> Result<bool, CoreError> {
    if !is_process_owned(pid, expected_working_dir) {
        return Ok(false);
    }
    let sig = if force_kill {
        libc::SIGKILL
    } else {
        libc::SIGTERM
    };
    let rc = unsafe { libc::kill(pid as libc::pid_t, sig) };
    if rc == 0 {
        Ok(true)
    } else {
        let err = std::io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::ESRCH) {
            Ok(false)
        } else {
            Err(CoreError::new(
                ErrorCode::IoError,
                format!("发送信号 {sig} 至 PID {pid} 失败: {err}"),
            ))
        }
    }
}
