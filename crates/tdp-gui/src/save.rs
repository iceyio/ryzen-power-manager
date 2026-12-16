//! Saving the config: `pkexec tdpctl apply-config`, which checks and writes
//! the root-owned file and reloads the daemon.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use tdp_core::apply::{ApplyInput, exit};
use tdp_core::config::{Config, render};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SaveOutcome {
    Saved,
    Cancelled,
    NotAuthorized,
    Changed,
    Invalid(String),
    Failed(String),
}

/// pkexec exits 126 when the password dialog is dismissed and 127 when not
/// authorized (also when no polkit agent is running).
pub fn outcome(code: Option<i32>, stderr: &str) -> SaveOutcome {
    let msg = || {
        let s = stderr.trim();
        s.strip_prefix("error: ").unwrap_or(s).to_string()
    };
    match code {
        Some(0) => SaveOutcome::Saved,
        Some(126) => SaveOutcome::Cancelled,
        Some(127) => SaveOutcome::NotAuthorized,
        Some(c) if c == i32::from(exit::CHANGED) => SaveOutcome::Changed,
        Some(c) if c == i32::from(exit::INVALID) => SaveOutcome::Invalid(msg()),
        Some(c) if c == i32::from(exit::NOT_ROOT) => {
            SaveOutcome::Failed("tdpctl did not run as root".into())
        }
        _ => SaveOutcome::Failed(msg()),
    }
}

pub fn message(o: &SaveOutcome) -> String {
    match o {
        SaveOutcome::Saved => "Saved".into(),
        SaveOutcome::Cancelled => "Save cancelled".into(),
        SaveOutcome::NotAuthorized => "Not authorized. If no password prompt appeared, start a polkit agent such as hyprpolkitagent or polkit-gnome.".into(),
        SaveOutcome::Changed => "The config file changed on disk. Reload, then edit again.".into(),
        SaveOutcome::Invalid(s) => s.clone(),
        SaveOutcome::Failed(s) => format!("Saving failed: {s}"),
    }
}

/// tdpctl installed next to the GUI binary (the polkit policy names that path).
pub fn tdpctl_path(exe: &Path) -> PathBuf {
    exe.parent().unwrap_or(Path::new("/")).join("tdpctl")
}

/// Runs `tdpctl` with stdin; returns its exit code and stderr.
pub type Runner = dyn FnOnce(&Path, &[u8]) -> std::io::Result<(Option<i32>, String)>;

pub fn save_with(expected: &str, cfg: &Config, tdpctl: &Path, run: Box<Runner>) -> SaveOutcome {
    let input = ApplyInput {
        expected: expected.into(),
        config: render(cfg),
    };
    let stdin = serde_json::to_vec(&input).expect("ApplyInput serializes");
    match run(tdpctl, &stdin) {
        Ok((code, stderr)) => outcome(code, &stderr),
        Err(e) => SaveOutcome::Failed(format!("cannot start pkexec: {e}")),
    }
}

/// Blocking: waits for the password dialog. Call off the UI thread.
pub fn save(expected: &str, cfg: &Config) -> SaveOutcome {
    let tdpctl = match std::env::current_exe() {
        Ok(exe) => tdpctl_path(&exe),
        Err(e) => return SaveOutcome::Failed(format!("cannot find tdpctl: {e}")),
    };
    save_with(
        expected,
        cfg,
        &tdpctl,
        Box::new(|t, stdin| run_pkexec_cmd(t, &["apply-config"], stdin)),
    )
}

/// Runs `pkexec <tdpctl> <args>` with `stdin`; returns its exit code and stderr.
pub fn run_pkexec_cmd(
    tdpctl: &Path,
    args: &[&str],
    stdin: &[u8],
) -> std::io::Result<(Option<i32>, String)> {
    let mut child = Command::new("pkexec")
        .arg(tdpctl)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()?;
    // Dropping stdin after writing closes it, so tdpctl sees end of input.
    if let Some(mut pipe) = child.stdin.take() {
        // A write error means pkexec exited early; its exit code says why.
        let _ = pipe.write_all(stdin);
    }
    let out = child.wait_with_output()?;
    Ok((
        out.status.code(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tdp_core::apply::ApplyInput;

    #[test]
    fn exit_codes_map_to_outcomes() {
        assert_eq!(outcome(Some(0), ""), SaveOutcome::Saved);
        assert_eq!(outcome(Some(126), ""), SaveOutcome::Cancelled);
        assert_eq!(outcome(Some(3), ""), SaveOutcome::Changed);
        assert_eq!(
            outcome(Some(2), "error: invalid config:\nx\n"),
            SaveOutcome::Invalid("invalid config:\nx".into())
        );
        assert!(matches!(outcome(None, "killed"), SaveOutcome::Failed(_)));
    }

    #[test]
    fn exit_127_names_polkit_agent() {
        assert!(message(&outcome(Some(127), "")).contains("polkit agent"));
    }

    #[test]
    fn sends_expected_and_rendered_config() {
        let cfg = Config::builtin();
        let got = save_with(
            "old",
            &cfg,
            Path::new("/usr/bin/tdpctl"),
            Box::new(|tdpctl, stdin| {
                assert_eq!(tdpctl, Path::new("/usr/bin/tdpctl"));
                let input: ApplyInput = serde_json::from_slice(stdin).unwrap();
                assert_eq!(
                    (input.expected.as_str(), input.config),
                    ("old", render(&Config::builtin()))
                );
                Ok((Some(0), String::new()))
            }),
        );
        assert_eq!(got, SaveOutcome::Saved);
    }

    #[test]
    fn spawn_failure_is_a_failed_outcome() {
        let got = save_with(
            "",
            &Config::builtin(),
            Path::new("x"),
            Box::new(|_, _| Err(std::io::ErrorKind::NotFound.into())),
        );
        assert!(matches!(got, SaveOutcome::Failed(m) if m.starts_with("cannot start pkexec")));
    }

    #[test]
    fn tdpctl_is_next_to_the_gui() {
        assert_eq!(
            tdpctl_path(Path::new("/usr/local/bin/tdp-gui")),
            PathBuf::from("/usr/local/bin/tdpctl")
        );
    }
}
