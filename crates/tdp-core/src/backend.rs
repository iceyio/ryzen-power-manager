//! Backends that apply limits. The real one runs `ryzenadj` directly (argv
//! only, never through a shell).

use crate::ryzenadj::{Info, parse_info};
use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// How long one ryzenadj call may take before it is killed.
pub const RYZENADJ_TIMEOUT: Duration = Duration::from_secs(10);

/// Shown when `ryzenadj --info` cannot read the power table.
pub const INFO_HINT: &str =
    "ryzenadj needs the ryzen_smu kernel module or the iomem=relaxed kernel parameter";

#[derive(Debug, thiserror::Error)]
pub enum BackendError {
    #[error("cannot run {path}: {source}")]
    Spawn {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("ryzenadj failed ({status}): {stderr}")]
    Failed { status: String, stderr: String },
    #[error("ryzenadj did not finish within {} s and was killed", .0.as_secs())]
    Timeout(Duration),
    #[error("ryzenadj --info unavailable: {0}")]
    InfoUnavailable(String),
}

pub trait Backend: Send {
    /// Runs ryzenadj with these arguments.
    fn apply(&mut self, args: &[String]) -> Result<(), BackendError>;
    /// Reads the current power table.
    fn info(&mut self) -> Result<Info, BackendError>;
}

/// Runs the `ryzenadj` binary at `path`, killing it after `timeout`.
pub struct Ryzenadj {
    pub path: PathBuf,
    pub timeout: Duration,
}

impl Ryzenadj {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            timeout: RYZENADJ_TIMEOUT,
        }
    }

    fn run(&self, args: &[String]) -> Result<String, BackendError> {
        let mut child = Command::new(&self.path)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|source| BackendError::Spawn {
                path: self.path.clone(),
                source,
            })?;
        // Drain both pipes on threads so a chatty child cannot block on a full pipe.
        let drain = |pipe: Option<Box<dyn Read + Send>>| {
            std::thread::spawn(move || {
                let mut buf = Vec::new();
                if let Some(mut p) = pipe {
                    let _ = p.read_to_end(&mut buf);
                }
                buf
            })
        };
        let out_thread = drain(child.stdout.take().map(|p| Box::new(p) as _));
        let err_thread = drain(child.stderr.take().map(|p| Box::new(p) as _));

        let deadline = Instant::now() + self.timeout;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                Ok(None) => {
                    let _ = child.kill();
                    // Reap in the background: a process stuck in the kernel may
                    // not exit right away, and the daemon must not wait for it.
                    std::thread::spawn(move || child.wait());
                    return Err(BackendError::Timeout(self.timeout));
                }
                Err(source) => {
                    return Err(BackendError::Spawn {
                        path: self.path.clone(),
                        source,
                    });
                }
            }
        };
        let stdout = String::from_utf8_lossy(&out_thread.join().unwrap_or_default()).into_owned();
        let stderr_bytes = err_thread.join().unwrap_or_default();
        if !status.success() {
            let stderr = String::from_utf8_lossy(&stderr_bytes);
            // ryzenadj prints some errors on stdout.
            let msg = if stderr.trim().is_empty() {
                &stdout
            } else {
                &*stderr
            };
            return Err(BackendError::Failed {
                status: status.to_string(),
                stderr: tail(msg.trim(), 500),
            });
        }
        log::debug!("ryzenadj {args:?}: {}", stdout.trim());
        Ok(stdout)
    }
}

impl Backend for Ryzenadj {
    fn apply(&mut self, args: &[String]) -> Result<(), BackendError> {
        self.run(args).map(drop)
    }

    fn info(&mut self) -> Result<Info, BackendError> {
        let out = self.run(&["--info".to_string()]).map_err(|e| match e {
            // Kept as is so the daemon can tell that ryzenadj hung.
            BackendError::Timeout(_) => e,
            e => BackendError::InfoUnavailable(format!("{e}; {INFO_HINT}")),
        })?;
        let info = parse_info(&out);
        if info.values.is_empty() {
            return Err(BackendError::InfoUnavailable(format!(
                "no power table in output; {INFO_HINT}"
            )));
        }
        Ok(info)
    }
}

/// Logs what it would run and changes nothing.
pub struct DryRun;

impl Backend for DryRun {
    fn apply(&mut self, args: &[String]) -> Result<(), BackendError> {
        log::info!("dry run: ryzenadj {}", args.join(" "));
        Ok(())
    }

    fn info(&mut self) -> Result<Info, BackendError> {
        Err(BackendError::InfoUnavailable("dry run".into()))
    }
}

fn tail(s: &str, max_chars: usize) -> String {
    let n = s.chars().count();
    s.chars().skip(n.saturating_sub(max_chars)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_binary_is_a_spawn_error() {
        let mut b = Ryzenadj::new("/nonexistent/ryzenadj");
        assert!(matches!(b.apply(&[]), Err(BackendError::Spawn { .. })));
        let err = b.info().unwrap_err().to_string();
        assert!(err.contains("ryzen_smu"), "{err}");
    }

    #[test]
    fn failing_command_reports_exit_status() {
        // `false` ignores its arguments and exits 1.
        let mut b = Ryzenadj::new("false");
        let err = b.apply(&["--stapm-limit=15000".into()]).unwrap_err();
        assert!(matches!(err, BackendError::Failed { .. }), "{err}");
    }

    #[test]
    fn hung_command_is_killed_after_timeout() {
        // `sleep 5` stands in for a ryzenadj that never returns.
        let mut b = Ryzenadj {
            path: "sleep".into(),
            timeout: Duration::from_millis(200),
        };
        let start = Instant::now();
        let err = b.apply(&["5".into()]).unwrap_err();
        assert!(matches!(err, BackendError::Timeout(_)), "{err}");
        assert!(start.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn hung_info_reports_timeout() {
        let dir = std::env::temp_dir().join(format!("tdp-hang-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("ryzenadj");
        std::fs::write(&script, "#!/bin/sh\nexec sleep 5\n").unwrap();
        std::fs::set_permissions(&script, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
        let mut b = Ryzenadj {
            path: script,
            timeout: Duration::from_millis(200),
        };
        let err = b.info().unwrap_err();
        std::fs::remove_dir_all(dir).unwrap();
        assert!(matches!(err, BackendError::Timeout(_)), "{err}");
    }

    #[test]
    fn captures_output_of_successful_command() {
        let b = Ryzenadj::new("echo");
        assert_eq!(b.run(&["hello".into()]).unwrap(), "hello\n");
    }

    #[test]
    fn tail_keeps_the_end() {
        assert_eq!(tail("abcdef", 3), "def");
        assert_eq!(tail("ab", 3), "ab");
    }
}
