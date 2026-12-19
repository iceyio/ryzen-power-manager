//! The Settings actions: privileged `tdpctl` commands, the service log,
//! the service state and the Repair checks.

use crate::prefs;
use crate::save::{self, SaveOutcome};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use tdp_core::config::Config;
use tdp_core::cpu::CpuClass;
use tdp_core::health::{self, Check, Facts, State};
use tdp_core::ipc::Status;

const SERVICE: &str = "tdpd.service";

/// The `tdpctl` subcommands the GUI runs through pkexec.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cmd {
    Repair,
    /// Repair, and add `iomem=relaxed`: only after "Allow power limits?".
    RepairAllowBootFix,
    Restart,
    Uninstall,
}

impl Cmd {
    fn args(self) -> &'static [&'static str] {
        match self {
            Self::Repair => &["repair"],
            Self::RepairAllowBootFix => &["repair", "--yes"],
            Self::Restart => &["restart"],
            Self::Uninstall => &["uninstall", "--yes"],
        }
    }
}

/// The outcome when `tdpctl` is gone, before asking for a password:
/// pkexec would report a missing program as "not authorized". Uninstall
/// removes tdpctl last, so its absence means a retried uninstall is done.
pub fn precheck(cmd: Cmd, tdpctl: &Path) -> Option<SaveOutcome> {
    if tdpctl.exists() {
        return None;
    }
    Some(match cmd {
        Cmd::Uninstall => SaveOutcome::Saved,
        Cmd::Repair | Cmd::RepairAllowBootFix | Cmd::Restart => {
            SaveOutcome::Failed("tdpctl is not installed. Reinstall ryzen-power-manager.".into())
        }
    })
}

/// Blocking: waits for the password dialog. Call off the UI thread.
pub fn run_admin(cmd: Cmd) -> SaveOutcome {
    let tdpctl = match std::env::current_exe() {
        Ok(exe) => save::tdpctl_path(&exe),
        Err(e) => return SaveOutcome::Failed(format!("cannot find tdpctl: {e}")),
    };
    if let Some(o) = precheck(cmd, &tdpctl) {
        return o;
    }
    match save::run_pkexec_cmd(&tdpctl, cmd.args(), &[]) {
        Ok((code, stderr)) => save::outcome(code, &stderr),
        Err(e) => SaveOutcome::Failed(format!("cannot start pkexec: {e}")),
    }
}

pub fn action_message(o: &SaveOutcome) -> String {
    match o {
        SaveOutcome::Saved => "Done".into(),
        SaveOutcome::Cancelled => "Cancelled".into(),
        SaveOutcome::Failed(s) | SaveOutcome::Invalid(s) => s.clone(),
        SaveOutcome::NotAuthorized | SaveOutcome::Changed => save::message(o),
    }
}

/// The word for `systemctl is-active` output.
pub fn service_state(is_active_stdout: &str) -> &'static str {
    match is_active_stdout.trim() {
        "active" => "Running",
        "failed" => "Failed",
        _ => "Stopped",
    }
}

/// `None` when journalctl printed only its own "-- ... --" notes, as it
/// does when the user may not read the system journal.
pub fn log_text(journal_stdout: &str) -> Option<String> {
    journal_stdout
        .lines()
        .any(|l| !l.trim().is_empty() && !l.starts_with("-- "))
        .then(|| journal_stdout.to_string())
}

fn stdout_of(cmd: &mut Command) -> Option<String> {
    let out = cmd
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn systemctl_ok(verb: &str) -> bool {
    Command::new("systemctl")
        .args([verb, "--quiet", SERVICE])
        .stdin(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// Blocking: runs `systemctl is-active` as the user.
pub fn read_service_state() -> &'static str {
    service_state(
        &stdout_of(Command::new("systemctl").args(["is-active", SERVICE])).unwrap_or_default(),
    )
}

/// Blocking: the service's last 200 journal lines, read as the user.
pub fn read_logs() -> Option<String> {
    let args = ["-u", SERVICE, "-n", "200", "--no-pager", "-o", "short"];
    log_text(&stdout_of(Command::new("journalctl").args(args))?)
}

/// Blocking: the Repair checks' inputs, gathered as the user. `status` is
/// the daemon's reply to a status request with `info: true`.
pub fn gather_facts(cfg_path: &Path, class: CpuClass, status: Option<&Status>) -> Facts {
    let read = |p: &str| std::fs::read_to_string(p).unwrap_or_default();
    let user = health::current_user()
        .or_else(|| std::env::var("USER").ok())
        .unwrap_or_default();
    let path = std::env::var("PATH").unwrap_or_default();
    let session = health::session_gids(&read("/proc/self/status"));
    Facts {
        cpu_supported: health::cpu_supported(class, Config::load(cfg_path).ok().as_ref()),
        config_ok: health::config_ok(cfg_path, class),
        service_active: systemctl_ok("is-active"),
        service_enabled: systemctl_ok("is-enabled"),
        membership: health::membership(&read("/etc/group"), &user, &session),
        ryzenadj_found: Path::new(tdp_core::BUNDLED_RYZENADJ).exists()
            || health::find_in_path(tdp_core::DEFAULT_RYZENADJ, &path).is_some(),
        info_error: status.map(|s| s.info_error.clone()),
        power_access: status.and_then(|s| s.power_access),
        limits_ok: status.and_then(Status::limits_ok),
        boot_tool: health::boot_tool(Path::new("/"), &health::with_system_dirs(&path)),
    }
}

const TRAY_UNIT: &str = "tdp-tray.service";

/// Written to the user's autostart folder to keep desktops that run
/// `/etc/xdg/autostart` from starting the tray once the user turned it off.
pub const AUTOSTART_OVERRIDE: &str =
    "[Desktop Entry]\nType=Application\nName=Ryzen Power Manager\nHidden=true\n";

/// `systemctl --user is-enabled` output: the tray starts at login.
pub fn autostart_on(is_enabled_stdout: &str) -> bool {
    is_enabled_stdout.trim() == "enabled"
}

/// Parses `systemctl --user is-enabled` stdout; empty output means the user
/// manager could not be queried.
pub fn parse_autostart(is_enabled_stdout: &str) -> Option<bool> {
    (!is_enabled_stdout.trim().is_empty()).then(|| autostart_on(is_enabled_stdout))
}

pub(crate) fn autostart_override_path_from(
    xdg_config_home: Option<&OsStr>,
    home: Option<&OsStr>,
) -> Option<PathBuf> {
    Some(prefs::xdg_config_dir(xdg_config_home, home)?.join("autostart/tdp-tray.desktop"))
}

fn autostart_override_path() -> Option<PathBuf> {
    autostart_override_path_from(
        std::env::var_os("XDG_CONFIG_HOME").as_deref(),
        std::env::var_os("HOME").as_deref(),
    )
}

/// Blocking: whether the tray starts at login. `None` when the user
/// service manager can't be asked.
pub fn read_autostart() -> Option<bool> {
    stdout_of(Command::new("systemctl").args(["--user", "is-enabled", TRAY_UNIT]))
        .and_then(|out| parse_autostart(&out))
}

fn user_systemctl(args: &[&str]) -> Result<(), String> {
    let out = Command::new("systemctl")
        .arg("--user")
        .args(args)
        .arg(TRAY_UNIT)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("cannot run systemctl: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

/// Blocking: turns starting the tray at login on or off for this user,
/// for the systemd user service and for XDG autostart.
pub fn set_autostart(on: bool) -> Result<(), String> {
    let path = autostart_override_path();
    if on {
        user_systemctl(&["unmask"])?;
        user_systemctl(&["enable"])?;
        if let Some(p) = path
            && std::fs::read_to_string(&p).is_ok_and(|t| t == AUTOSTART_OVERRIDE)
        {
            std::fs::remove_file(&p).map_err(|e| format!("cannot remove {}: {e}", p.display()))?;
        }
    } else {
        user_systemctl(&["disable"])?;
        user_systemctl(&["mask"])?;
        if let Some(p) = path {
            let write = || -> std::io::Result<()> {
                std::fs::create_dir_all(p.parent().unwrap_or(Path::new("/")))?;
                std::fs::write(&p, AUTOSTART_OVERRIDE)
            };
            write().map_err(|e| format!("cannot write {}: {e}", p.display()))?;
        }
    }
    Ok(())
}

/// Starts `tdp-tray` if it is installed next to `tdp-gui` and not already running.
pub fn ensure_tray() {
    use std::os::unix::process::CommandExt;
    if tdp_core::process::is_instance_running("tdp-tray") {
        return;
    }
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let Some(tray) = exe.parent().map(|dir| dir.join("tdp-tray")) else {
        return;
    };
    if !tray.is_file() {
        return;
    }
    match Command::new(&tray)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
    {
        Ok(mut child) => {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        }
        Err(e) => log::warn!("cannot start {}: {e}", tray.display()),
    }
}

/// Stops this user's tray icon once the program is uninstalled.
pub fn stop_tray() {
    tdp_core::process::stop_user_process("tdp-tray");
}

pub fn check_label(c: Check) -> &'static str {
    match c {
        Check::CpuSupported => "CPU supported",
        Check::ConfigLoads => "Config file",
        Check::ServiceRunning => "Service running",
        Check::ServiceEnabled => "Service starts at boot",
        Check::InTdpGroup => "Your account can reach the service",
        Check::RyzenadjInstalled => "ryzenadj installed",
        Check::PowerAccess | Check::SecureBoot | Check::BootLoader => "Power limits",
        Check::PowerTable => "ryzenadj can read the power table",
    }
}

pub fn state_label(c: Check, s: &State) -> &'static str {
    match s {
        State::Ok => "OK",
        State::Skipped => "–",
        State::NeedsRelogin => "Log out and back in",
        State::NeedsRestart => "Restart to enable",
        State::Problem => match c {
            Check::CpuSupported => "Not supported",
            Check::ConfigLoads => "Broken",
            Check::ServiceRunning => "Stopped",
            Check::ServiceEnabled => "Off",
            Check::InTdpGroup => "Not allowed",
            Check::RyzenadjInstalled => "Missing",
            Check::PowerAccess => "Not set up",
            Check::SecureBoot => "Blocked by Secure Boot",
            Check::BootLoader => "Add iomem=relaxed to your boot loader, then restart",
            Check::PowerTable => "No access",
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::save::outcome;

    #[test]
    fn admin_outcomes_map_exit_codes() {
        assert_eq!(action_message(&outcome(Some(126), "")), "Cancelled");
        assert_eq!(action_message(&outcome(Some(0), "")), "Done");
        assert_eq!(
            action_message(&outcome(Some(127), "")),
            save::message(&SaveOutcome::NotAuthorized)
        );
        assert_eq!(
            action_message(&outcome(Some(1), "error: usermod failed")),
            "usermod failed"
        );
    }

    #[test]
    fn missing_tdpctl_is_not_a_password_problem() {
        let gone = Path::new("/nonexistent/tdpctl");
        assert_eq!(precheck(Cmd::Uninstall, gone), Some(SaveOutcome::Saved));
        let Some(SaveOutcome::Failed(msg)) = precheck(Cmd::Restart, gone) else {
            panic!("expected a failure");
        };
        assert!(msg.contains("not installed"), "{msg}");
        assert_eq!(precheck(Cmd::Repair, Path::new("/bin/sh")), None);
    }

    #[test]
    fn only_the_allow_dialog_passes_yes() {
        assert_eq!(Cmd::Repair.args(), ["repair"]);
        assert_eq!(Cmd::RepairAllowBootFix.args(), ["repair", "--yes"]);
        assert_eq!(Cmd::Uninstall.args(), ["uninstall", "--yes"]);
    }

    #[test]
    fn service_state_words() {
        assert_eq!(service_state("active\n"), "Running");
        assert_eq!(service_state("failed\n"), "Failed");
        assert_eq!(service_state("inactive\n"), "Stopped");
    }

    #[test]
    fn autostart_reads_systemctl_answer() {
        assert!(autostart_on("enabled\n"));
        assert!(!autostart_on("masked\n"));
        assert!(!autostart_on("disabled\n"));
        assert!(!autostart_on(""));
        assert_eq!(parse_autostart("enabled\n"), Some(true));
        assert_eq!(parse_autostart("disabled\n"), Some(false));
        assert_eq!(parse_autostart("masked\n"), Some(false));
        assert_eq!(parse_autostart(""), None);
        assert_eq!(parse_autostart("  \n"), None);
        assert!(AUTOSTART_OVERRIDE.contains("Hidden=true"));
    }

    #[test]
    fn autostart_override_ignores_empty_xdg_config_home() {
        assert_eq!(
            autostart_override_path_from(Some(OsStr::new("")), Some(OsStr::new("/home/u"))),
            Some(PathBuf::from("/home/u/.config/autostart/tdp-tray.desktop"))
        );
        assert_eq!(
            autostart_override_path_from(Some(OsStr::new("/xdg")), Some(OsStr::new("/home/u"))),
            Some(PathBuf::from("/xdg/autostart/tdp-tray.desktop"))
        );
        assert_eq!(
            autostart_override_path_from(Some(OsStr::new("")), Some(OsStr::new(""))),
            None
        );
    }

    #[test]
    fn log_text_detects_empty() {
        assert_eq!(log_text("-- No entries --\n"), None);
        assert!(log_text("Dec 16 09:12:03 host tdpd[812]: applied silent\n").is_some());
    }
}
