//! tdpd: applies Ryzen power limits from the root-owned config and reapplies
//! them on resume, AC changes and on a timer.

mod daemon;
mod server;
mod state;

use anyhow::Context;
use clap::Parser;
use daemon::{Daemon, Host, Sample};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};
use tdp_core::access::{self, PowerAccess};
use tdp_core::backend::{Backend, DryRun, Ryzenadj};
use tdp_core::ipc::{Request, Response};
use tdp_core::{cpu, locks};
use tdp_core::{power, resume, sensors};

const TICK: Duration = Duration::from_secs(2);
/// Exit code for a config tdpd cannot use, or an unsupported CPU. tdpd.service
/// names it, so systemd does not restart tdpd until someone fixes that.
const EXIT_CONFIG: i32 = 78;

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
    /// ryzenadj binary to run [default: the bundled one, else ryzenadj on PATH].
    #[arg(long)]
    ryzenadj: Option<PathBuf>,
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

struct SensorReader {
    k10temp: Option<PathBuf>,
    cpu_freqs: Vec<PathBuf>,
    gpu_busy: Option<PathBuf>,
    gpu_clock: Option<sensors::GpuClockSource>,
    prev_times: Option<sensors::CpuTimes>,
}

impl SensorReader {
    fn new(sys_root: &Path) -> Self {
        let amd_gpu = sensors::find_amd_gpu(&sys_root.join("sys/class/drm"));
        let k10temp = sensors::find_k10temp(Path::new(sensors::HWMON_ROOT));
        if k10temp.is_none() {
            log::info!("no k10temp sensor; temperature history comes from ryzenadj");
        }
        Self {
            k10temp,
            cpu_freqs: sensors::find_cpu_freq_paths(Path::new(sensors::CPU_ROOT)),
            gpu_busy: amd_gpu.as_ref().map(|d| d.join("gpu_busy_percent")),
            gpu_clock: amd_gpu.as_deref().and_then(sensors::find_gpu_clock_source),
            prev_times: None,
        }
    }

    fn read(&mut self, battery_w: Option<f32>) -> Sample {
        let times = sensors::read_proc_stat_cpu_times(Path::new(sensors::PROC_STAT));
        let usage_pct = match (self.prev_times, times) {
            (Some(p), Some(c)) => sensors::usage_percent(p, c),
            _ => None,
        };
        self.prev_times = times;
        Sample {
            temp_c: self.k10temp.as_deref().and_then(sensors::read_temp_c),
            clock_ghz: sensors::read_clock_ghz_from(&self.cpu_freqs),
            usage_pct,
            gpu_usage_pct: self
                .gpu_busy
                .as_deref()
                .and_then(sensors::read_gpu_usage_from),
            gpu_clock_ghz: self
                .gpu_clock
                .as_ref()
                .and_then(sensors::read_gpu_clock_from),
            battery_w,
        }
    }

    fn reset_usage(&mut self) {
        self.prev_times = None;
    }
}

fn broadcast(subscribers: &mut Vec<Sender<Response>>, daemon: &mut Daemon, now: Instant) {
    if subscribers.is_empty() {
        return;
    }
    if let Some(snap) = daemon.take_tray_update(now) {
        subscribers.retain(|tx| tx.send(snap.clone()).is_ok());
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
        let ryzenadj = args.ryzenadj.unwrap_or_else(tdp_core::ryzenadj_path);
        log::info!("ryzenadj: {}", ryzenadj.display());
        Box::new(Ryzenadj::new(ryzenadj))
    };
    let mut sensor_reader = SensorReader::new(&args.sys_root);
    let daemon = Daemon::new(
        args.config,
        args.state_dir.join("state.json"),
        cpu,
        backend,
        Box::new(SystemHost {
            dgpu: cpu::amd_gpu_count(&args.sys_root) >= 2,
            root: args.sys_root,
        }),
        args.dry_run,
    );
    let mut daemon = daemon.unwrap_or_else(|e| {
        log::error!("{e:#}");
        std::process::exit(EXIT_CONFIG)
    });

    let listener = server::bind(&args.socket)
        .with_context(|| format!("cannot listen on {}", args.socket.display()))?;
    let (jobs_tx, jobs) = mpsc::channel();
    server::spawn(listener, jobs_tx);
    log::info!("listening on {}", args.socket.display());

    let mut subscribers: Vec<Sender<Response>> = Vec::new();
    let initial_power =
        power::read_power(&args.power_supply_dir, daemon.has_low_battery_rule(), false);
    daemon.start(
        Instant::now(),
        initial_power.on_ac,
        initial_power.battery_percent,
        resume::suspended_time(),
    );
    let mut next_tick = Instant::now() + TICK;
    loop {
        match jobs.recv_timeout(next_tick.saturating_duration_since(Instant::now())) {
            Ok(server::Job::Subscribe(tx)) => {
                let now = Instant::now();
                if tx.send(daemon.snapshot(now)).is_ok() {
                    subscribers.push(tx);
                }
            }
            Ok(server::Job::Request(req, reply)) => {
                let now = Instant::now();
                if matches!(req, Request::History) && !daemon.sampling_active(now) {
                    daemon.activate_history(now);
                    let bw = power::read_power(&args.power_supply_dir, false, true).battery_draw_w;
                    let sample = sensor_reader.read(bw);
                    daemon.sample(now, sample);
                }
                let _ = reply.send(daemon.handle(req, now));
                broadcast(&mut subscribers, &mut daemon, now);
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => anyhow::bail!("socket thread stopped"),
        }
        if Instant::now() >= next_tick {
            let now = Instant::now();
            let sampling = daemon.sampling_active(now);
            let pwr = power::read_power(
                &args.power_supply_dir,
                daemon.has_low_battery_rule(),
                sampling,
            );
            daemon.tick(
                now,
                pwr.on_ac,
                pwr.battery_percent,
                resume::suspended_time(),
            );
            broadcast(&mut subscribers, &mut daemon, now);
            if sampling {
                let sample = sensor_reader.read(pwr.battery_draw_w);
                daemon.sample(now, sample);
            } else {
                sensor_reader.reset_usage();
            }
            next_tick = Instant::now() + TICK;
        }
    }
}
