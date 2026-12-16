//! Single-instance locking, user-process signaling, and running a command
//! with a timeout.

use std::ffi::OsStr;
use std::fs::{DirBuilder, File, OpenOptions};
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};

fn current_uid() -> u32 {
    // SAFETY: getuid has no preconditions and cannot fail.
    unsafe { libc::getuid() }
}

/// Path for a per-user instance lock file.
pub fn lock_path(name: &str, xdg_runtime_dir: Option<&OsStr>, uid: u32) -> PathBuf {
    let base = match xdg_runtime_dir.filter(|d| !d.is_empty()) {
        Some(dir) => PathBuf::from(dir).join("ryzen-power-manager"),
        None => PathBuf::from(format!("/tmp/ryzen-power-manager-{uid}")),
    };
    base.join(format!("{name}.lock"))
}

/// Acquires an exclusive non-blocking lock on `path`.
///
/// Returns `Ok(Some(file))` while held, `Ok(None)` if another process holds
/// the lock, or `Err` on I/O failure.
pub fn try_lock_file(path: &Path) -> io::Result<Option<File>> {
    if let Some(dir) = path.parent() {
        DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    }
    let file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(path)?;
    // SAFETY: `file.as_raw_fd()` is a valid open file descriptor.
    let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    if rc == 0 {
        return Ok(Some(file));
    }
    let err = io::Error::last_os_error();
    if err.kind() == io::ErrorKind::WouldBlock {
        Ok(None)
    } else {
        Err(err)
    }
}

/// Acquires the current user's instance lock for `name`.
pub fn try_lock_instance(name: &str) -> io::Result<Option<File>> {
    let path = lock_path(
        name,
        std::env::var_os("XDG_RUNTIME_DIR").as_deref(),
        current_uid(),
    );
    try_lock_file(&path)
}

/// Whether another process currently holds the instance lock for `name`.
pub fn is_instance_running(name: &str) -> bool {
    matches!(try_lock_instance(name), Ok(None))
}

fn matches_process_name(dir: &Path, name: &str) -> bool {
    if let Ok(comm) = std::fs::read_to_string(dir.join("comm")) {
        if comm.trim() == name {
            return true;
        }
    }
    if let Ok(exe) = std::fs::read_link(dir.join("exe")) {
        if let Some(file) = exe.file_name().and_then(OsStr::to_str) {
            if file == name || file == format!("{name} (deleted)") {
                return true;
            }
        }
    }
    false
}

/// PIDs under `proc_root` owned by `uid` matching `name`, excluding `my_pid`.
pub fn find_user_pids(proc_root: &Path, uid: u32, my_pid: u32, name: &str) -> Vec<libc::pid_t> {
    let Ok(entries) = std::fs::read_dir(proc_root) else {
        return Vec::new();
    };
    let mut pids = Vec::new();
    for entry in entries.flatten() {
        let fname = entry.file_name();
        let Some(pid_str) = fname.to_str() else {
            continue;
        };
        let Ok(pid) = pid_str.parse::<libc::pid_t>() else {
            continue;
        };
        if pid <= 0 || u32::try_from(pid).is_ok_and(|p| p == my_pid) {
            continue;
        }
        let dir = entry.path();
        if std::fs::metadata(&dir).is_ok_and(|m| m.uid() == uid) && matches_process_name(&dir, name)
        {
            pids.push(pid);
        }
    }
    pids
}

/// Sends `SIGTERM` to every process owned by the current user named `name`.
pub fn stop_user_process(name: &str) {
    let uid = current_uid();
    let my_pid = std::process::id();
    for pid in find_user_pids(Path::new("/proc"), uid, my_pid, name) {
        // SAFETY: `pid` is a positive PID owned by the current user.
        unsafe {
            libc::kill(pid, libc::SIGTERM);
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum RunError {
    #[error("{0}")]
    Io(#[from] io::Error),
    #[error("did not finish within {} s and was killed", .0.as_secs())]
    Timeout(std::time::Duration),
}

#[cfg(target_os = "linux")]
fn open_pidfd(pid: u32) -> Option<std::os::fd::OwnedFd> {
    use std::os::fd::{FromRawFd, RawFd};
    // SAFETY: `pidfd_open` takes a PID and flags (0); returning `-1` on failure is safe.
    let fd = unsafe {
        libc::syscall(
            libc::SYS_pidfd_open,
            libc::c_uint::from(pid),
            0 as libc::c_uint,
        )
    };
    if fd >= 0 {
        // SAFETY: `pidfd_open` returned a valid, newly opened file descriptor.
        Some(unsafe { std::os::fd::OwnedFd::from_raw_fd(fd as RawFd) })
    } else {
        None
    }
}

#[cfg(not(target_os = "linux"))]
fn open_pidfd(_pid: u32) -> Option<std::os::fd::OwnedFd> {
    None
}

fn set_nonblocking(fd: std::os::fd::RawFd) -> io::Result<()> {
    // SAFETY: `fd` is a valid open file descriptor.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `fd` is valid and `flags | O_NONBLOCK` is a valid status flag mask.
    if unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn drain_pipe<R: std::io::Read>(pipe: &mut Option<R>, buf: &mut Vec<u8>) {
    let mut chunk = [0u8; 4096];
    loop {
        let Some(p) = pipe.as_mut() else { return };
        match p.read(&mut chunk) {
            Ok(0) => {
                *pipe = None;
                return;
            }
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => return,
            Err(_) => {
                *pipe = None;
                return;
            }
        }
    }
}

fn remaining_poll_ms(deadline: std::time::Instant) -> Option<libc::c_int> {
    let now = std::time::Instant::now();
    if now >= deadline {
        return None;
    }
    let rem = deadline.duration_since(now);
    let ms = i32::try_from(rem.as_millis()).unwrap_or(i32::MAX);
    Some(ms.max(1))
}

fn kill_and_reap_async(mut child: std::process::Child, timeout: std::time::Duration) -> RunError {
    let _ = child.kill();
    // Reap in the background: a process stuck in the kernel may not
    // exit right away, and the caller must not wait for it.
    std::thread::spawn(move || child.wait());
    RunError::Timeout(timeout)
}

/// Runs `cmd` with stdin closed and stdout/stderr captured, killing it after
/// `timeout`. A non-zero exit is not an error; check `Output::status`.
pub fn output_with_timeout(
    cmd: &mut std::process::Command,
    timeout: std::time::Duration,
) -> Result<std::process::Output, RunError> {
    use std::os::fd::AsRawFd;
    use std::process::Stdio;
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let pidfd = open_pidfd(child.id());
    let mut stdout_pipe = child.stdout.take();
    let mut stderr_pipe = child.stderr.take();
    if let Some(p) = stdout_pipe.as_ref() {
        set_nonblocking(p.as_raw_fd())?;
    }
    if let Some(p) = stderr_pipe.as_ref() {
        set_nonblocking(p.as_raw_fd())?;
    }

    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let deadline = std::time::Instant::now() + timeout;
    let mut backoff = std::time::Duration::from_millis(1);

    let status = loop {
        let Some(timeout_ms) = remaining_poll_ms(deadline) else {
            return Err(kill_and_reap_async(child, timeout));
        };

        if stdout_pipe.is_none() && stderr_pipe.is_none() && pidfd.is_none() {
            if let Some(status) = child.try_wait()? {
                break status;
            }
            let Some(rem) = deadline.checked_duration_since(std::time::Instant::now()) else {
                return Err(kill_and_reap_async(child, timeout));
            };
            std::thread::sleep(backoff.min(rem));
            backoff = (backoff * 2).min(std::time::Duration::from_millis(20));
            continue;
        }

        let mut pfds = [libc::pollfd {
            fd: -1,
            events: libc::POLLIN,
            revents: 0,
        }; 3];
        let mut nfds = 0usize;
        let out_idx = stdout_pipe.as_ref().map(|p| {
            let idx = nfds;
            pfds[idx].fd = p.as_raw_fd();
            nfds += 1;
            idx
        });
        let err_idx = stderr_pipe.as_ref().map(|p| {
            let idx = nfds;
            pfds[idx].fd = p.as_raw_fd();
            nfds += 1;
            idx
        });
        let pid_idx = pidfd.as_ref().map(|p| {
            let idx = nfds;
            pfds[idx].fd = p.as_raw_fd();
            nfds += 1;
            idx
        });

        // SAFETY: `pfds` holds `nfds <= 3` valid descriptors and `poll` writes only within `nfds`.
        let rc = unsafe { libc::poll(pfds.as_mut_ptr(), nfds as libc::nfds_t, timeout_ms) };
        if rc < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(err.into());
        }
        if rc == 0 {
            return Err(kill_and_reap_async(child, timeout));
        }

        if let Some(idx) = out_idx {
            if pfds[idx].revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0 {
                drain_pipe(&mut stdout_pipe, &mut stdout);
            }
        }
        if let Some(idx) = err_idx {
            if pfds[idx].revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0 {
                drain_pipe(&mut stderr_pipe, &mut stderr);
            }
        }
        if let Some(idx) = pid_idx {
            if pfds[idx].revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0 {
                let status = child.wait()?;
                drain_pipe(&mut stdout_pipe, &mut stdout);
                drain_pipe(&mut stderr_pipe, &mut stderr);
                break status;
            }
        }
    };

    Ok(std::process::Output {
        status,
        stdout,
        stderr,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_with_timeout_kills_hung_command() {
        let start = std::time::Instant::now();
        let err = output_with_timeout(
            std::process::Command::new("sleep").arg("5"),
            std::time::Duration::from_millis(200),
        )
        .unwrap_err();
        assert!(matches!(err, RunError::Timeout(_)), "{err}");
        assert!(start.elapsed() < std::time::Duration::from_secs(2));
    }

    #[test]
    fn output_with_timeout_captures_output() {
        let out = output_with_timeout(
            std::process::Command::new("echo").arg("hi"),
            std::time::Duration::from_secs(5),
        )
        .unwrap();
        assert!(out.status.success());
        assert_eq!(out.stdout, b"hi\n");
        let err = output_with_timeout(
            &mut std::process::Command::new("/nonexistent/x"),
            std::time::Duration::from_secs(5),
        )
        .unwrap_err();
        assert!(matches!(err, RunError::Io(_)), "{err}");
    }

    #[test]
    fn output_with_timeout_has_no_polling_delay() {
        let start = std::time::Instant::now();
        for _ in 0..10 {
            let out = output_with_timeout(
                &mut std::process::Command::new("true"),
                std::time::Duration::from_secs(5),
            )
            .unwrap();
            assert!(out.status.success());
        }
        assert!(start.elapsed() < std::time::Duration::from_millis(150));
    }

    #[test]
    fn output_with_timeout_drains_large_stdout_and_stderr() {
        let out = output_with_timeout(
            std::process::Command::new("sh").args([
                "-c",
                "head -c 131072 /dev/zero; head -c 131072 /dev/zero >&2",
            ]),
            std::time::Duration::from_secs(5),
        )
        .unwrap();
        assert!(out.status.success());
        assert_eq!(out.stdout.len(), 128 * 1024);
        assert_eq!(out.stderr.len(), 128 * 1024);
    }

    #[test]
    fn lock_path_prefers_runtime_dir_then_tmp() {
        assert_eq!(
            lock_path("tdp-tray", Some(OsStr::new("/run/user/1000")), 1000),
            PathBuf::from("/run/user/1000/ryzen-power-manager/tdp-tray.lock")
        );
        assert_eq!(
            lock_path("tdp-tray", Some(OsStr::new("")), 1000),
            PathBuf::from("/tmp/ryzen-power-manager-1000/tdp-tray.lock")
        );
        assert_eq!(
            lock_path("tdp-tray", None, 1000),
            PathBuf::from("/tmp/ryzen-power-manager-1000/tdp-tray.lock")
        );
    }

    #[test]
    fn try_lock_file_blocks_second_holder_until_dropped() {
        let dir = std::env::temp_dir().join(format!("tdp-core-lock-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("tdp-tray.lock");

        let guard = try_lock_file(&path).unwrap().expect("first lock succeeds");
        assert!(
            try_lock_file(&path).unwrap().is_none(),
            "second lock blocked"
        );
        drop(guard);
        assert!(
            try_lock_file(&path).unwrap().is_some(),
            "lock available after drop"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn find_user_pids_matches_comm_and_skips_self() {
        let dir = std::env::temp_dir().join(format!("tdp-core-proc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("101")).unwrap();
        std::fs::write(dir.join("101/comm"), "tdp-gui\n").unwrap();
        std::fs::create_dir_all(dir.join("202")).unwrap();
        std::fs::write(dir.join("202/comm"), "tdp-gui\n").unwrap();
        std::fs::create_dir_all(dir.join("303")).unwrap();
        std::fs::write(dir.join("303/comm"), "other\n").unwrap();
        std::fs::create_dir_all(dir.join("not-a-pid")).unwrap();

        let uid = current_uid();
        let pids = find_user_pids(&dir, uid, 101, "tdp-gui");
        assert_eq!(pids, vec![202]);
        assert_eq!(
            find_user_pids(&dir, uid + 1, 101, "tdp-gui"),
            Vec::<libc::pid_t>::new()
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
