//! tdpctl: command-line client for tdpd.

mod admin;
mod apply;
mod output;

use anyhow::bail;
use clap::{Parser, Subcommand};
use serde::Serialize;
use std::io::{IsTerminal, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use tdp_core::apply::exit;
use tdp_core::config::{Config, ConfigError};
use tdp_core::envelope::Envelope;
use tdp_core::ipc::{self, Request, Response};
use tdp_core::validate::{effective_envelope, validate_for_cpu};

#[derive(Parser)]
#[command(version, about = "Control the ryzen-power-manager daemon")]
struct Cli {
    /// Daemon socket.
    #[arg(long, global = true, default_value = tdp_core::DEFAULT_SOCKET_PATH)]
    socket: PathBuf,
    /// Print JSON instead of text.
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Show mode, active profile and live values.
    Status,
    /// List the configured profiles.
    List,
    /// Pin a profile (manual mode) until `auto`.
    Set { profile: String },
    /// Switch profiles automatically on AC/battery.
    Auto,
    /// Apply the active profile again now.
    Reapply,
    /// Reload the daemon's config file.
    Reload,
    /// Show the CPU class and its envelope (no daemon needed).
    Detect {
        /// Config whose [envelope] overrides to include [default: /etc/ryzen-power-manager/config.toml].
        #[arg(long)]
        config: Option<PathBuf>,
    },
    /// Validate a config file for this CPU (no daemon needed).
    CheckConfig {
        #[arg(default_value = tdp_core::DEFAULT_CONFIG_PATH)]
        path: PathBuf,
    },
    /// Write a new config from stdin and reload the daemon (used by tdp-gui through pkexec).
    ApplyConfig,
    /// Fix a broken config, the service, the tdp group and power-limit access (root; used by tdp-gui through pkexec).
    Repair {
        /// Add iomem=relaxed to the boot loader without asking.
        #[arg(long)]
        yes: bool,
    },
    /// Restart tdpd.service (root; used by tdp-gui through pkexec).
    Restart,
    /// Remove ryzen-power-manager from this system (root; used by tdp-gui through pkexec).
    Uninstall {
        /// Do not ask for confirmation.
        #[arg(long)]
        yes: bool,
    },
}

/// The polkit policy lets pkexec run tdpctl as root with any arguments, and
/// `auth_admin_keep` reuses the password for a while. Only the admin commands
/// (`apply-config`, `repair`, `restart`, `uninstall`: fixed paths and
/// commands, checked input) may run that way: `check-config` or
/// `detect --config` would print root-only files.
fn pkexec_allows(cmd: &Command, pkexec_uid: Option<&std::ffi::OsStr>) -> bool {
    pkexec_uid.is_none()
        || matches!(
            cmd,
            Command::ApplyConfig
                | Command::Repair { .. }
                | Command::Restart
                | Command::Uninstall { .. }
        )
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    // pkexec sets PKEXEC_UID itself; the caller cannot clear it.
    if !pkexec_allows(&cli.command, std::env::var_os("PKEXEC_UID").as_deref()) {
        eprintln!("error: only apply-config, repair, restart and uninstall may run through pkexec");
        return ExitCode::FAILURE;
    }
    match run(cli) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::FAILURE
        }
    }
}

fn run(cli: Cli) -> anyhow::Result<ExitCode> {
    let request = match cli.command {
        Command::Status => Request::Status { info: true },
        Command::List => Request::List,
        Command::Set { profile } => Request::Set { profile },
        Command::Auto => Request::Auto,
        Command::Reapply => Request::Reapply,
        Command::Reload => Request::Reload,
        Command::Detect { config } => return detect(config.as_deref(), &cli.socket, cli.json),
        Command::CheckConfig { path } => return check_config(&path, cli.json),
        Command::ApplyConfig => return apply_config(),
        Command::Repair { yes } => return repair(yes),
        Command::Restart => return restart(),
        Command::Uninstall { yes } => return uninstall(yes),
    };
    let show_info = matches!(request, Request::Status { .. });
    match ipc::call(&cli.socket, &request)? {
        Response::Error { message } => bail!(message),
        Response::History { .. } | Response::Snapshot { .. } => {
            bail!("unexpected reply from the daemon")
        }
        Response::Profiles { profiles } => {
            if cli.json {
                print_json(&profiles);
            } else {
                print!("{}", output::profiles(&profiles));
            }
            Ok(ExitCode::SUCCESS)
        }
        Response::Status(s) => {
            if cli.json {
                print_json(&s);
            } else {
                let profile = Config::load(std::path::Path::new(tdp_core::DEFAULT_CONFIG_PATH))
                    .ok()
                    .and_then(|c| c.profiles.get(&s.active_profile).cloned());
                let now = tdp_core::now_unix();
                print!("{}", output::status(&s, show_info, now, profile.as_ref()));
            }
            // A failed apply after a command the user just gave is an error.
            // While an apply is pending, last_apply is the previous one.
            if let Some(e) = failed_apply_error(&s, show_info) {
                eprintln!("error: applying the profile failed: {e}");
                Ok(ExitCode::FAILURE)
            } else {
                Ok(ExitCode::SUCCESS)
            }
        }
    }
}

fn failed_apply_error(s: &tdp_core::ipc::Status, show_info: bool) -> Option<&str> {
    if show_info || s.apply_pending {
        return None;
    }
    s.last_apply.as_ref().and_then(|a| a.error.as_deref())
}

#[derive(Serialize)]
struct DetectReport {
    cpu: tdp_core::cpu::Cpu,
    supported: bool,
    envelope: Option<Envelope>,
    /// Where envelope overrides came from, if any.
    config: Option<String>,
    note: Option<String>,
    /// The chip family, when the daemon knows it.
    family: Option<String>,
    cpufreq_driver: Option<String>,
}

fn build_detect_report(
    config_path: Option<&std::path::Path>,
    default_path: &std::path::Path,
    cpu: tdp_core::cpu::Cpu,
) -> anyhow::Result<DetectReport> {
    let (cfg, config) = match config_path {
        Some(p) => (Config::load(p)?, Some(p.display().to_string())),
        None => match Config::load(default_path) {
            Ok(c) => (c, Some(default_path.display().to_string())),
            Err(ConfigError::Read { source, .. })
                if source.kind() == std::io::ErrorKind::NotFound =>
            {
                (Config::builtin(), None)
            }
            Err(e) => return Err(e.into()),
        },
    };
    let (envelope, note) = match effective_envelope(&cfg, cpu.class) {
        Ok(e) => (Some(e), None),
        Err(e) => (None, Some(e.to_string())),
    };
    Ok(DetectReport {
        supported: Envelope::for_class(cpu.class).is_some(),
        cpu,
        envelope,
        config,
        note,
        family: None,
        cpufreq_driver: None,
    })
}

fn detect(
    config_path: Option<&std::path::Path>,
    socket: &std::path::Path,
    json: bool,
) -> anyhow::Result<ExitCode> {
    let cpu = tdp_core::cpu::detect()?;
    let mut report = build_detect_report(
        config_path,
        std::path::Path::new(tdp_core::DEFAULT_CONFIG_PATH),
        cpu,
    )?;
    // The daemon reads the family from ryzenadj; without it there is none.
    report.family = match ipc::call(socket, &Request::Status { info: false }) {
        Ok(Response::Status(s)) => s.cpu_family,
        _ => None,
    };
    report.cpufreq_driver = tdp_core::cpufreq::read_caps(std::path::Path::new("/")).driver;
    if json {
        print_json(&report);
    } else {
        print!("{}", output::detect(&report));
    }
    Ok(ExitCode::SUCCESS)
}

#[derive(Serialize)]
struct CheckReport {
    path: String,
    ok: bool,
    errors: Vec<String>,
}

fn check_config(path: &std::path::Path, json: bool) -> anyhow::Result<ExitCode> {
    let cpu = tdp_core::cpu::detect()?;
    let errors = match Config::load(path) {
        Err(e) => vec![e.to_string()],
        Ok(cfg) => match validate_for_cpu(&cfg, cpu.class) {
            Ok(_) => vec![],
            Err(errs) => errs.0.iter().map(ToString::to_string).collect(),
        },
    };
    let report = CheckReport {
        path: path.display().to_string(),
        ok: errors.is_empty(),
        errors,
    };
    if json {
        print_json(&report);
    } else if report.ok {
        println!("{}: OK for {} [{}]", report.path, cpu.model, cpu.class);
    } else {
        eprintln!("{}: invalid", report.path);
        for e in &report.errors {
            eprintln!("  {e}");
        }
    }
    Ok(if report.ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

fn is_root() -> bool {
    // SAFETY: geteuid has no preconditions and cannot fail.
    unsafe { libc::geteuid() == 0 }
}

/// Runs as root through pkexec, so it only ever touches the fixed config
/// and socket paths, never ones the calling user chose (`--socket` is ignored).
fn apply_config() -> anyhow::Result<ExitCode> {
    if !is_root() {
        eprintln!("error: apply-config must run as root (through pkexec)");
        return Ok(ExitCode::from(exit::NOT_ROOT));
    }
    let class = tdp_core::cpu::detect()?.class;
    let result = apply::run(
        std::path::Path::new(tdp_core::DEFAULT_CONFIG_PATH),
        std::path::Path::new(tdp_core::DEFAULT_SOCKET_PATH),
        class,
        std::io::stdin().lock(),
    );
    Ok(match result {
        Ok(apply::Applied::Reloaded) => {
            println!("config saved and reloaded");
            ExitCode::SUCCESS
        }
        Ok(apply::Applied::DaemonDown(e)) => {
            eprintln!("warning: config saved, but the daemon was not reloaded: {e}");
            ExitCode::SUCCESS
        }
        Ok(apply::Applied::ReloadRejected(m)) => {
            eprintln!("error: config saved, but the daemon rejected it: {m}");
            ExitCode::FAILURE
        }
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::from(e.exit_code())
        }
    })
}

/// Asks on the terminal. Anything but `y` is no.
fn confirm(question: &str) -> anyhow::Result<bool> {
    eprint!("{question} [y/N] ");
    std::io::stderr().flush()?;
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer)?;
    Ok(matches!(answer.trim(), "y" | "Y"))
}

/// Consent for uninstall: `--yes`, or `y` typed at a terminal.
/// Without a terminal, `--yes` is required (tdp-gui passes it after asking).
fn uninstall_consent(
    yes: bool,
    tty: bool,
    ask: impl FnOnce() -> anyhow::Result<bool>,
) -> anyhow::Result<bool> {
    if yes {
        return Ok(true);
    }
    if tty { ask() } else { Ok(false) }
}

/// Whether repair offers the boot loader change: access is not set up, the
/// limits did not apply without it (or the daemon can't say), and a tool
/// can make the change.
fn boot_fix_applies(
    access: tdp_core::access::PowerAccess,
    limits_ok: Option<bool>,
    can_edit_boot: bool,
) -> bool {
    access == tdp_core::access::PowerAccess::NotSetUp && limits_ok != Some(true) && can_edit_boot
}

/// What to do by hand when repair leaves power-limit access unset: no tool,
/// no consent, or a boot loader change that waits for a restart.
fn access_hint(
    access: tdp_core::access::PowerAccess,
    limits_ok: Option<bool>,
    boot_fixed: bool,
) -> Option<&'static str> {
    use tdp_core::access::PowerAccess::{NotSetUp, RestartPending};
    match access {
        RestartPending => {
            Some("iomem=relaxed is in the boot loader; restart the computer to enable power limits")
        }
        NotSetUp if !boot_fixed && limits_ok != Some(true) => Some(
            "power limits need SMU access: add iomem=relaxed to your boot loader or install \
             the ryzen_smu kernel module, then restart the computer",
        ),
        _ => None,
    }
}

/// Consent for the boot loader change: `--yes`, or `y` typed at a terminal.
/// pkexec alone is no consent: tdp-gui passes `--yes` only after asking.
fn boot_fix_consent(
    applies: bool,
    yes: bool,
    tty: bool,
    ask: impl FnOnce() -> anyhow::Result<bool>,
) -> anyhow::Result<bool> {
    if !applies || yes {
        return Ok(applies);
    }
    if tty { ask() } else { Ok(false) }
}

/// Runs as root through pkexec, so `--socket` is ignored and only the fixed
/// daemon socket path is used.
fn repair(yes: bool) -> anyhow::Result<ExitCode> {
    if !is_root() {
        eprintln!("error: repair must run as root (through pkexec)");
        return Ok(ExitCode::from(exit::NOT_ROOT));
    }
    let paths = admin::Paths::system();
    let class = tdp_core::cpu::detect()?.class;
    let user = admin::invoking_user();
    // Only offer the fix when a tool can apply it (the Repair row's rule).
    let access = tdp_core::access::detect(&paths.root);
    let limits_ok = match ipc::call(
        std::path::Path::new(tdp_core::DEFAULT_SOCKET_PATH),
        &Request::Status { info: false },
    ) {
        Ok(Response::Status(s)) => s.limits_ok(),
        _ => None,
    };
    let nixos = tdp_core::health::nixos(&paths.root);
    let applies = boot_fix_applies(access, limits_ok, nixos || paths.can_edit_boot());
    // On NixOS repair only says what to set in configuration.nix, so there is
    // nothing to consent to, and the GRUB hint below must not show.
    let kernel_param = if nixos {
        applies
    } else {
        boot_fix_consent(applies, yes, std::io::stdin().is_terminal(), || {
            confirm(
                "Add iomem=relaxed to the boot loader? It lets root map more physical memory through /dev/mem.",
            )
        })?
    };
    let fixed = admin::repair(
        &paths,
        user.as_deref().map_err(String::as_str),
        class,
        kernel_param,
        access,
        &mut admin::SystemRunner,
    )?;
    if fixed.is_empty() {
        println!("nothing to repair");
    }
    for line in fixed {
        println!("{line}");
    }
    if let Some(hint) = access_hint(access, limits_ok, kernel_param) {
        eprintln!("note: {hint}");
    }
    Ok(ExitCode::SUCCESS)
}

fn restart() -> anyhow::Result<ExitCode> {
    if !is_root() {
        eprintln!("error: restart must run as root (through pkexec)");
        return Ok(ExitCode::from(exit::NOT_ROOT));
    }
    admin::restart(&mut admin::SystemRunner)?;
    println!("restarted {}", admin::SERVICE);
    Ok(ExitCode::SUCCESS)
}

fn uninstall(yes: bool) -> anyhow::Result<ExitCode> {
    if !is_root() {
        eprintln!("error: uninstall must run as root (use sudo or pkexec)");
        return Ok(ExitCode::from(exit::NOT_ROOT));
    }
    let tty = std::io::stdin().is_terminal();
    if !uninstall_consent(yes, tty, || confirm("Uninstall ryzen-power-manager?"))? {
        if !yes && !tty {
            eprintln!("error: pass --yes to uninstall without a terminal");
        }
        return Ok(ExitCode::FAILURE);
    }
    admin::uninstall(
        &admin::Paths::system(),
        &std::env::current_exe()?,
        &mut admin::SystemRunner,
    )?;
    println!("ryzen-power-manager was uninstalled");
    if let Some(note) = tdp_core::access::iomem_note_at(std::path::Path::new("/")) {
        eprintln!("note: {note}");
    }
    Ok(ExitCode::SUCCESS)
}

fn print_json<T: Serialize>(v: &T) {
    println!("{}", serde_json::to_string_pretty(v).expect("serializable"));
}

#[cfg(test)]
mod tests {
    use super::*;
    use tdp_core::config::DEFAULT_CONFIG_TOML;
    use tdp_core::cpu::{Cpu, CpuClass};
    use tdp_core::ipc::{ApplyRecord, Status};
    use tdp_core::mode::Mode;

    fn u_cpu() -> Cpu {
        Cpu {
            model: "AMD Ryzen 5 3500U".into(),
            class: CpuClass::U,
        }
    }

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("tdpctl-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn boot_fix_only_when_limits_did_not_apply() {
        use tdp_core::access::PowerAccess::{Available, NotSetUp};
        assert!(boot_fix_applies(NotSetUp, None, true), "service down");
        assert!(boot_fix_applies(NotSetUp, Some(false), true));
        assert!(!boot_fix_applies(NotSetUp, Some(true), true));
        assert!(!boot_fix_applies(NotSetUp, None, false), "no tool");
        assert!(!boot_fix_applies(Available, Some(false), true));
    }

    #[test]
    fn access_hint_when_access_stays_unset() {
        use tdp_core::access::PowerAccess::{Available, NotSetUp, RestartPending, SecureBoot};
        assert!(
            access_hint(NotSetUp, None, false).is_some(),
            "no tool or declined"
        );
        assert!(access_hint(NotSetUp, Some(false), false).is_some());
        assert_eq!(access_hint(NotSetUp, None, true), None, "just fixed");
        assert_eq!(
            access_hint(NotSetUp, Some(true), false),
            None,
            "limits work"
        );
        assert!(access_hint(RestartPending, Some(true), false).is_some());
        assert_eq!(access_hint(Available, Some(false), false), None);
        assert_eq!(access_hint(SecureBoot, Some(false), false), None);
    }

    #[test]
    fn boot_fix_needs_yes_or_a_typed_y() {
        let never = || -> anyhow::Result<bool> { panic!("must not ask") };
        // Through pkexec (tdp-gui) without --yes: no terminal, no consent.
        assert!(!boot_fix_consent(true, false, false, never).unwrap());
        assert!(boot_fix_consent(true, true, false, never).unwrap());
        assert!(boot_fix_consent(true, true, true, never).unwrap());
        assert!(boot_fix_consent(true, false, true, || Ok(true)).unwrap());
        assert!(!boot_fix_consent(true, false, true, || Ok(false)).unwrap());
        assert!(!boot_fix_consent(false, true, true, never).unwrap());
    }

    #[test]
    fn uninstall_needs_yes_or_a_typed_y() {
        let never = || -> anyhow::Result<bool> { panic!("must not ask") };
        assert!(!uninstall_consent(false, false, never).unwrap());
        assert!(uninstall_consent(true, false, never).unwrap());
        assert!(uninstall_consent(true, true, never).unwrap());
        assert!(uninstall_consent(false, true, || Ok(true)).unwrap());
        assert!(!uninstall_consent(false, true, || Ok(false)).unwrap());
    }

    #[test]
    fn pkexec_runs_only_admin_commands() {
        let uid = Some(std::ffi::OsStr::new("1000"));
        assert!(pkexec_allows(&Command::ApplyConfig, uid));
        assert!(pkexec_allows(&Command::Repair { yes: false }, uid));
        assert!(pkexec_allows(&Command::Repair { yes: true }, uid));
        assert!(pkexec_allows(&Command::Restart, uid));
        assert!(pkexec_allows(&Command::Uninstall { yes: false }, uid));
        let read_any_file = Command::CheckConfig {
            path: "/etc/shadow".into(),
        };
        assert!(!pkexec_allows(&read_any_file, uid));
        assert!(!pkexec_allows(&Command::Detect { config: None }, uid));
        assert!(!pkexec_allows(&Command::Status, uid));
        assert!(pkexec_allows(&read_any_file, None));
    }

    #[test]
    fn detect_uses_builtin_when_default_missing() {
        let dir = temp_dir("missing-default");
        let missing = dir.join("config.toml");
        let report = build_detect_report(None, &missing, u_cpu()).unwrap();
        assert_eq!(report.config, None);
        assert_eq!(report.envelope, Envelope::for_class(CpuClass::U));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn detect_reports_unsupported_desktop_cpu() {
        let dir = temp_dir("desktop-default");
        let missing = dir.join("config.toml");
        let desktop = Cpu {
            model: "AMD Ryzen 7 5800X 8-Core Processor".into(),
            class: CpuClass::Desktop,
        };
        let report = build_detect_report(None, &missing, desktop).unwrap();
        assert!(!report.supported);
        assert_eq!(report.envelope, None);
        assert!(report.note.unwrap().contains("force = true"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn detect_errors_on_corrupt_default_config() {
        let dir = temp_dir("corrupt-default");
        let cfg = dir.join("config.toml");
        std::fs::write(&cfg, "not valid toml = [").unwrap();
        assert!(build_detect_report(None, &cfg, u_cpu()).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn detect_errors_on_missing_explicit_config() {
        let dir = temp_dir("missing-explicit");
        let missing = dir.join("nope.toml");
        let default = dir.join("default.toml");
        assert!(build_detect_report(Some(&missing), &default, u_cpu()).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn detect_applies_explicit_config_overrides() {
        let dir = temp_dir("explicit-override");
        let cfg = dir.join("config.toml");
        std::fs::write(
            &cfg,
            format!("{DEFAULT_CONFIG_TOML}\n[envelope]\nstapm_max_w = 28\n"),
        )
        .unwrap();
        let report = build_detect_report(Some(&cfg), &dir.join("default.toml"), u_cpu()).unwrap();
        assert_eq!(
            report.config.as_deref(),
            Some(cfg.to_string_lossy().as_ref())
        );
        assert_eq!(report.envelope.unwrap().stapm_max_w, 28);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn failed_apply_error_respects_show_info_and_pending() {
        let mut s = Status {
            mode: Mode::Manual,
            active_profile: "turbo".into(),
            on_ac: Some(true),
            cpu_model: "AMD Ryzen 5 3500U".into(),
            cpu_class: CpuClass::U,
            dry_run: false,
            last_apply: Some(ApplyRecord {
                profile: "turbo".into(),
                reason: "manual".into(),
                at_unix: 1,
                error: Some("boom".into()),
                ..Default::default()
            }),
            apply_pending: false,
            info: None,
            info_error: None,
            cpu_family: None,
            capabilities: tdp_core::ipc::Capabilities::default(),
            stock_governor: None,
            stock_power_mode: None,
            stock_energy_pref: None,
            stock_boost: None,
            locks: std::collections::BTreeMap::new(),
            power_access: None,
        };
        assert_eq!(failed_apply_error(&s, false), Some("boom"));
        assert_eq!(failed_apply_error(&s, true), None);
        s.apply_pending = true;
        assert_eq!(failed_apply_error(&s, false), None);
        s.apply_pending = false;
        s.last_apply.as_mut().unwrap().error = None;
        assert_eq!(failed_apply_error(&s, false), None);
    }
}
