//! tdpctl: command-line client for tdpd.

mod output;

use anyhow::bail;
use clap::{Parser, Subcommand};
use serde::Serialize;
use std::path::PathBuf;
use std::process::ExitCode;
use tdp_core::config::{Config, ConfigError};
use tdp_core::envelope::Envelope;
use tdp_core::ipc::{self, Request, Response};
use tdp_core::validate::{effective_envelope, validate_for_cpu};

#[derive(Parser)]
#[command(version, about = "Control the ryzen-tdp-manager daemon")]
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
        /// Config whose [envelope] overrides to include [default: /etc/ryzen-tdp-manager/config.toml].
        #[arg(long)]
        config: Option<PathBuf>,
    },
    /// Validate a config file for this CPU (no daemon needed).
    CheckConfig {
        #[arg(default_value = tdp_core::DEFAULT_CONFIG_PATH)]
        path: PathBuf,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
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
        Command::Detect { config } => return detect(config.as_deref(), cli.json),
        Command::CheckConfig { path } => return check_config(&path, cli.json),
    };
    let show_info = matches!(request, Request::Status { .. });
    match ipc::call(&cli.socket, &request)? {
        Response::Error { message } => bail!(message),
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
                print!("{}", output::status(&s, show_info, tdp_core::now_unix()));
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
    })
}

fn detect(config_path: Option<&std::path::Path>, json: bool) -> anyhow::Result<ExitCode> {
    let cpu = tdp_core::cpu::detect()?;
    let report = build_detect_report(
        config_path,
        std::path::Path::new(tdp_core::DEFAULT_CONFIG_PATH),
        cpu,
    )?;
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

fn print_json<T: Serialize>(v: &T) {
    println!("{}", serde_json::to_string_pretty(v).expect("serializable"));
}
