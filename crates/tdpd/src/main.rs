//! tdpd: applies Ryzen power limits from the root-owned config and reapplies
//! them on resume, AC changes and on a timer.

mod daemon;
mod server;
mod state;

use anyhow::Context;
use clap::Parser;
use daemon::{Daemon, Host, Sample};
use std::path::PathBuf;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};
use tdp_core::access::{self, PowerAccess};
use tdp_core::backend::{Backend, DryRun, Ryzenadj};
use tdp_core::{cpu, locks};
use tdp_core::{power, resume, sensors};

const TICK: Duration = Duration::from_secs(2);

/// The real machine, rooted at `/`.
struct SystemHost {
    root: PathBuf,
    dgpu: bool,
}

impl Host for SystemHost {
    fn root(&self) -> &std::path::Path {
        &self.root
    }
    fn active_units(&mut self, units: &[&str]) -> Vec<String> {
        locks::active_units(units)
    }
    fn power_access(&mut self) -> PowerAccess {
        access::detect(&self.root)
    }
    fn dgpu(&self) -> bool {
        self.dgpu
    }
}

#[derive(Parser)]
#[command(version, about)]
struct Args {
    /// Config file.
    #[arg(long, default_value = tdp_core::DEFAULT_CONFIG_PATH)]
    config: PathBuf,
    /// Unix socket to listen on.
    #[arg(long, default_value = tdp_core::DEFAULT_SOCKET_PATH)]
    socket: PathBuf,
    /// Directory for state.json.
    #[arg(long, default_value = tdp_core::DEFAULT_STATE_DIR)]
    state_dir: PathBuf,
    /// ryzenadj binary to run.
    #[arg(long, default_value = tdp_core::DEFAULT_RYZENADJ)]
    ryzenadj: PathBuf,
    /// Log with timestamps for running in a terminal (default: journald format).
    #[arg(long)]
    foreground: bool,
    /// Log the ryzenadj commands instead of running them.
    #[arg(long)]
    dry_run: bool,
    /// Power supply directory to watch (for testing).
    #[arg(long, hide = true, default_value = power::SYSFS_POWER_SUPPLY)]
    power_supply_dir: PathBuf,
    /// System root for sysfs/procfs reads (for testing).
    #[arg(long, hide = true, default_value = "/")]
    sys_root: PathBuf,
}

fn main() {
    let args = Args::parse();
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info"))
        .format_timestamp(
            args.foreground
                .then_some(env_logger::TimestampPrecision::Seconds),
        )
        .init();
    if let Err(e) = run(args) {
        log::error!("{e:#}");
        std::process::exit(1);
    }
}

fn run(args: Args) -> anyhow::Result<()> {
    let cpu = tdp_core::cpu::detect().context("cannot read /proc/cpuinfo")?;
    log::info!("CPU: {} [{}]", cpu.model, cpu.class);

    std::fs::create_dir_all(&args.state_dir)
        .with_context(|| format!("cannot create {}", args.state_dir.display()))?;
    let backend: Box<dyn Backend> = if args.dry_run {
        Box::new(DryRun)
    } else {
        Box::new(Ryzenadj::new(&args.ryzenadj))
    };
    let amd_gpu = sensors::find_amd_gpu(&args.sys_root.join("sys/class/drm"));
    let mut daemon = Daemon::new(
        args.config,
        args.state_dir.join("state.json"),
        cpu,
        backend,
        Box::new(SystemHost {
            dgpu: cpu::amd_gpu_count(&args.sys_root) >= 2,
            root: args.sys_root,
        }),
        args.dry_run,
    )?;

    let listener = server::bind(&args.socket)
        .with_context(|| format!("cannot listen on {}", args.socket.display()))?;
    let (jobs_tx, jobs) = mpsc::channel();
    server::spawn(listener, jobs_tx);
    log::info!("listening on {}", args.socket.display());

    let ac = || power::ac_online(&args.power_supply_dir);
    let battery = || power::battery_percent(&args.power_supply_dir);
    let k10temp = sensors::find_k10temp(std::path::Path::new(sensors::HWMON_ROOT));
    if k10temp.is_none() {
        log::info!("no k10temp sensor; temperature history comes from ryzenadj");
    }
    let cpu_times = || {
        std::fs::read_to_string(sensors::PROC_STAT)
            .ok()
            .and_then(|s| sensors::read_cpu_times(&s))
    };
    let mut prev_times = cpu_times();
    daemon.start(Instant::now(), ac(), battery(), resume::suspended_time());
    let mut next_tick = Instant::now() + TICK;
    loop {
        match jobs.recv_timeout(next_tick.saturating_duration_since(Instant::now())) {
            Ok((req, reply)) => {
                let _ = reply.send(daemon.handle(req, Instant::now()));
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => anyhow::bail!("socket thread stopped"),
        }
        if Instant::now() >= next_tick {
            daemon.tick(Instant::now(), ac(), battery(), resume::suspended_time());
            let times = cpu_times();
            let usage = match (prev_times, times) {
                (Some(p), Some(c)) => sensors::usage_percent(p, c),
                _ => None,
            };
            prev_times = times;
            daemon.sample(
                Instant::now(),
                Sample {
                    temp_c: k10temp.as_deref().and_then(sensors::read_temp_c),
                    clock_ghz: sensors::read_clock_ghz(std::path::Path::new(sensors::CPU_ROOT)),
                    usage_pct: usage,
                    gpu_usage_pct: amd_gpu.as_deref().and_then(sensors::read_gpu_usage),
                    gpu_clock_ghz: amd_gpu.as_deref().and_then(sensors::read_gpu_clock_ghz),
                    battery_w: power::battery_draw_w(&args.power_supply_dir),
                },
            );
            next_tick = Instant::now() + TICK;
        }
    }
}
