//! Backends that apply limits. The real one runs `ryzenadj` directly (argv
//! only, never through a shell).

use crate::ryzenadj::{Info, parse_info};
use std::path::PathBuf;
use std::process::Command;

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
    #[error("ryzenadj --info unavailable: {0}")]
    InfoUnavailable(String),
}

pub trait Backend: Send {
    /// Runs ryzenadj with these arguments.
    fn apply(&mut self, args: &[String]) -> Result<(), BackendError>;
    /// Reads the current power table.
    fn info(&mut self) -> Result<Info, BackendError>;
}

/// Runs the `ryzenadj` binary at `path`.
pub struct Ryzenadj {
    pub path: PathBuf,
}

impl Ryzenadj {
    fn run(&self, args: &[String]) -> Result<String, BackendError> {
        let out = Command::new(&self.path)
            .args(args)
            .output()
            .map_err(|source| BackendError::Spawn {
                path: self.path.clone(),
                source,
            })?;
        let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr);
            // ryzenadj prints some errors on stdout.
            let msg = if stderr.trim().is_empty() {
                &stdout
            } else {
                &*stderr
            };
            return Err(BackendError::Failed {
                status: out.status.to_string(),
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
        let out = self
            .run(&["--info".to_string()])
            .map_err(|e| BackendError::InfoUnavailable(format!("{e}; {INFO_HINT}")))?;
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
        let mut b = Ryzenadj {
            path: "/nonexistent/ryzenadj".into(),
        };
        assert!(matches!(b.apply(&[]), Err(BackendError::Spawn { .. })));
        let err = b.info().unwrap_err().to_string();
        assert!(err.contains("ryzen_smu"), "{err}");
    }

    #[test]
    fn failing_command_reports_exit_status() {
        // `false` ignores its arguments and exits 1.
        let mut b = Ryzenadj {
            path: "false".into(),
        };
        let err = b.apply(&["--stapm-limit=15000".into()]).unwrap_err();
        assert!(matches!(err, BackendError::Failed { .. }), "{err}");
    }

    #[test]
    fn tail_keeps_the_end() {
        assert_eq!(tail("abcdef", 3), "def");
        assert_eq!(tail("ab", 3), "ab");
    }
}
