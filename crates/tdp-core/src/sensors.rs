//! Live readings: temperature from the kernel's k10temp sensor, CPU clock
//! from cpufreq and CPU usage from `/proc/stat` (none need root), and power
//! usage from ryzenadj's info table, with a short history for the GUI's
//! graphs.

use crate::ryzenadj::Info;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub const HWMON_ROOT: &str = "/sys/class/hwmon";
/// 5 minutes of temperature at one sample a second.
pub const TEMP_SAMPLES: usize = 300;
/// 5 minutes of power usage at one sample every 5 seconds.
pub const POWER_SAMPLES: usize = 60;
/// Older readings show as "–" instead of looking live (power is read every
/// 5 s, so this allows two missed reads).
pub const MAX_AGE: Duration = Duration::from_secs(12);
/// How far back the graphs reach.
pub const WINDOW: Duration = Duration::from_secs(300);

/// `temp1_input` (Tctl) of the hwmon device named `k10temp`.
pub fn find_k10temp(root: &Path) -> Option<PathBuf> {
    std::fs::read_dir(root).ok()?.flatten().find_map(|e| {
        let dir = e.path();
        let name = std::fs::read_to_string(dir.join("name")).ok()?;
        (name.trim() == "k10temp").then(|| dir.join("temp1_input"))
    })
}

/// Degrees Celsius from a millidegree hwmon file.
pub fn read_temp_c(input: &Path) -> Option<f32> {
    let milli: i32 = std::fs::read_to_string(input).ok()?.trim().parse().ok()?;
    #[expect(
        clippy::cast_precision_loss,
        reason = "temperatures are far below 2^24"
    )]
    Some(milli as f32 / 1000.0)
}

#[expect(clippy::cast_possible_truncation, reason = "watts and °C fit in f32")]
fn info_value(info: &Info, key: &str) -> Option<f32> {
    info.values.get(key).map(|v| *v as f32)
}

/// Socket power, or the fast power reading on chips without it (Picasso).
pub fn power_from_info(info: &Info) -> Option<f32> {
    info_value(info, "SOCKET POWER").or_else(|| info_value(info, "PPT VALUE FAST"))
}

pub fn temp_from_info(info: &Info) -> Option<f32> {
    info_value(info, "THM VALUE CORE")
}

pub const CPU_ROOT: &str = "/sys/devices/system/cpu";
pub const PROC_STAT: &str = "/proc/stat";
pub const DRM_ROOT: &str = "/sys/class/drm";
/// 5 minutes of CPU clock at one sample a second (the GUI's own history).
pub const CLOCK_SAMPLES: usize = 300;
/// 5 minutes of CPU usage at one sample a second (the GUI's own history).
pub const USAGE_SAMPLES: usize = 300;
/// 5 minutes of GPU usage at one sample a second (the GUI's own history).
pub const GPU_SAMPLES: usize = 300;
/// 5 minutes of battery draw at one sample a second (the GUI's own history).
pub const BATTERY_SAMPLES: usize = 300;

/// Returns the `device` directory of the primary AMD GPU under `drm_root`
/// (`card<N>` with `vendor == "0x1002"` and `gpu_busy_percent`), preferring
/// `boot_vga == "1"` and then the lowest card number.
pub fn find_amd_gpu(drm_root: &Path) -> Option<PathBuf> {
    let mut candidates: Vec<(bool, u32, PathBuf)> = Vec::new();
    for entry in std::fs::read_dir(drm_root).ok()?.flatten() {
        let name = entry.file_name();
        let n = name.to_string_lossy();
        let Some(num_str) = n.strip_prefix("card") else {
            continue;
        };
        if num_str.is_empty() || !num_str.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let Ok(card_num) = num_str.parse::<u32>() else {
            continue;
        };
        let device = entry.path().join("device");
        let vendor = std::fs::read_to_string(device.join("vendor")).ok();
        if vendor.as_deref().map(str::trim) != Some("0x1002") {
            continue;
        }
        if !device.join("gpu_busy_percent").exists() {
            continue;
        }
        let not_boot = std::fs::read_to_string(device.join("boot_vga"))
            .ok()
            .as_deref()
            .map(str::trim)
            != Some("1");
        candidates.push((not_boot, card_num, device));
    }
    candidates.sort_by_key(|(not_boot, num, _)| (*not_boot, *num));
    candidates.into_iter().next().map(|(_, _, dev)| dev)
}

/// AMD GPU busy percentage (0–100) from a `gpu_busy_percent` sysfs file.
pub fn read_gpu_usage_from(path: &Path) -> Option<f32> {
    let pct: u32 = std::fs::read_to_string(path).ok()?.trim().parse().ok()?;
    #[expect(clippy::cast_precision_loss, reason = "percentages are 0..=100")]
    Some(pct.min(100) as f32)
}

/// AMD GPU busy percentage (0–100) from `device/gpu_busy_percent`.
pub fn read_gpu_usage(device: &Path) -> Option<f32> {
    read_gpu_usage_from(&device.join("gpu_busy_percent"))
}

/// Cached sysfs source for the AMD GPU shader clock.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GpuClockSource {
    HwmonFreq(PathBuf),
    DpmSclk(PathBuf),
}

/// Locates the AMD GPU shader clock file once (`hwmon/hwmon*/freq1_input`,
/// preferring `freq1_label == "sclk"`, else `pp_dpm_sclk`).
pub fn find_gpu_clock_source(device: &Path) -> Option<GpuClockSource> {
    if let Some(path) = find_gpu_clock_hwmon(&device.join("hwmon")) {
        return Some(GpuClockSource::HwmonFreq(path));
    }
    let dpm = device.join("pp_dpm_sclk");
    dpm.exists().then_some(GpuClockSource::DpmSclk(dpm))
}

/// Reads AMD GPU shader clock in GHz from a previously located [`GpuClockSource`].
pub fn read_gpu_clock_from(source: &GpuClockSource) -> Option<f32> {
    match source {
        GpuClockSource::HwmonFreq(path) => read_gpu_clock_hwmon_file(path),
        GpuClockSource::DpmSclk(path) => read_gpu_clock_dpm(path),
    }
}

/// AMD GPU shader clock in GHz from `hwmon/hwmon*/freq1_input` (preferring
/// `freq1_label == "sclk"`) or falling back to the active `*` line in
/// `pp_dpm_sclk`.
pub fn read_gpu_clock_ghz(device: &Path) -> Option<f32> {
    let source = find_gpu_clock_source(device)?;
    read_gpu_clock_from(&source)
}

fn find_gpu_clock_hwmon(hwmon_dir: &Path) -> Option<PathBuf> {
    let mut fallback: Option<PathBuf> = None;
    for entry in std::fs::read_dir(hwmon_dir).ok()?.flatten() {
        let dir = entry.path();
        let freq = dir.join("freq1_input");
        let Ok(raw) = std::fs::read_to_string(&freq) else {
            continue;
        };
        if raw.trim().parse::<u64>().is_err() {
            continue;
        }
        let is_sclk = std::fs::read_to_string(dir.join("freq1_label"))
            .ok()
            .as_deref()
            .map(str::trim)
            == Some("sclk");
        if is_sclk {
            return Some(freq);
        }
        if fallback.is_none() {
            fallback = Some(freq);
        }
    }
    fallback
}

fn read_gpu_clock_hwmon_file(path: &Path) -> Option<f32> {
    let hz = std::fs::read_to_string(path)
        .ok()?
        .trim()
        .parse::<u64>()
        .ok()?;
    #[expect(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        reason = "GPU clocks in Hz fit comfortably in f64 and GHz fits in f32"
    )]
    Some((hz as f64 / 1_000_000_000.0) as f32)
}

fn read_gpu_clock_dpm(path: &Path) -> Option<f32> {
    let text = std::fs::read_to_string(path).ok()?;
    for line in text.lines() {
        let trimmed = line.trim();
        if !trimmed.ends_with('*') {
            continue;
        }
        for tok in trimmed.split_whitespace() {
            let lower = tok.to_ascii_lowercase();
            if let Some(num) = lower.strip_suffix("mhz") {
                if let Ok(mhz) = num.parse::<f32>() {
                    if mhz.is_finite() {
                        return Some(mhz / 1000.0);
                    }
                }
            }
        }
    }
    None
}

/// Discovers `cpuN/cpufreq/<file>` paths under `cpu_root`.
fn cpufreq_paths(cpu_root: &Path, file: &str) -> Vec<PathBuf> {
    let Ok(dir) = std::fs::read_dir(cpu_root) else {
        return Vec::new();
    };
    dir.flatten()
        .filter(|e| {
            let name = e.file_name();
            let name = name.to_string_lossy();
            name.strip_prefix("cpu")
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        })
        .map(|e| e.path().join("cpufreq").join(file))
        .collect()
}

/// Discovers `cpuN/cpufreq/scaling_cur_freq` paths once for repeated clock reads.
pub fn find_cpu_freq_paths(cpu_root: &Path) -> Vec<PathBuf> {
    cpufreq_paths(cpu_root, "scaling_cur_freq")
}

/// Mean current clock in GHz across pre-discovered `scaling_cur_freq` paths.
pub fn read_clock_ghz_from(paths: &[PathBuf]) -> Option<f32> {
    let mut sum = 0.0_f32;
    let mut count = 0_u32;
    for path in paths {
        let Some(khz) = std::fs::read_to_string(path)
            .ok()
            .and_then(|s| s.trim().parse::<u32>().ok())
        else {
            continue;
        };
        #[expect(clippy::cast_precision_loss, reason = "clocks are far below 2^24 kHz")]
        {
            sum += khz as f32 / 1_000_000.0;
        }
        count += 1;
    }
    #[expect(clippy::cast_precision_loss, reason = "CPU counts are small")]
    (count > 0).then(|| sum / count as f32)
}

/// The mean current clock of all CPUs, in GHz.
pub fn read_clock_ghz(cpu_root: &Path) -> Option<f32> {
    read_clock_ghz_from(&find_cpu_freq_paths(cpu_root))
}

/// The highest clock any CPU can reach, in GHz.
pub fn max_clock_ghz(cpu_root: &Path) -> Option<f32> {
    cpufreq_paths(cpu_root, "cpuinfo_max_freq")
        .into_iter()
        .filter_map(|p| {
            let khz: u32 = std::fs::read_to_string(p).ok()?.trim().parse().ok()?;
            #[expect(clippy::cast_precision_loss, reason = "clocks are far below 2^24 kHz")]
            Some(khz as f32 / 1_000_000.0)
        })
        .reduce(f32::max)
}

/// Idle and total jiffies from the aggregate `cpu` line of `/proc/stat`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CpuTimes {
    pub idle: u64,
    pub total: u64,
}

/// Reads only the aggregate `cpu ` line from `/proc/stat` without reading the
/// rest of the file.
pub fn read_proc_stat_cpu_times(path: &Path) -> Option<CpuTimes> {
    use std::io::{BufRead, BufReader};
    let file = std::fs::File::open(path).ok()?;
    let mut reader = BufReader::new(file);
    let mut line = String::new();
    while reader.read_line(&mut line).ok()? > 0 {
        if line.starts_with("cpu ") {
            return read_cpu_times(&line);
        }
        line.clear();
    }
    None
}

/// Parses `/proc/stat`'s text. Idle includes iowait; total is user, nice,
/// system, idle, iowait, irq, softirq and steal.
pub fn read_cpu_times(proc_stat: &str) -> Option<CpuTimes> {
    let line = proc_stat.lines().find(|l| l.starts_with("cpu "))?;
    let mut f = [0_u64; 8];
    let mut count = 0_usize;
    for tok in line.split_whitespace().skip(1).take(8) {
        f[count] = tok.parse().ok()?;
        count += 1;
    }
    if count < 5 {
        return None;
    }
    Some(CpuTimes {
        idle: f[3] + f[4],
        total: f[..count].iter().sum(),
    })
}

/// Percent of time busy between two reads. `None` when no time passed or a
/// counter went backwards.
pub fn usage_percent(prev: CpuTimes, cur: CpuTimes) -> Option<f32> {
    let total = cur.total.checked_sub(prev.total)?;
    let idle = cur.idle.checked_sub(prev.idle)?;
    if total == 0 || idle > total {
        return None;
    }
    #[expect(clippy::cast_precision_loss, reason = "jiffy deltas are small")]
    let busy = 1.0 - idle as f32 / total as f32;
    Some((busy * 100.0).clamp(0.0, 100.0))
}

/// The most recent samples, oldest first.
#[derive(Debug, Clone)]
pub struct History {
    cap: usize,
    samples: VecDeque<(Instant, f32)>,
}

impl History {
    pub fn new(cap: usize) -> Self {
        Self {
            cap,
            samples: VecDeque::with_capacity(cap),
        }
    }

    /// Rebuilds a history from [`History::points`] taken at `now`.
    pub fn from_points(cap: usize, now: Instant, points: &[(f32, f32)]) -> Self {
        let mut h = Self::new(cap);
        for &(ago, v) in points {
            let ago = Duration::try_from_secs_f32(ago).unwrap_or_default();
            h.push(now.checked_sub(ago).unwrap_or(now), v);
        }
        h
    }

    pub fn push(&mut self, at: Instant, v: f32) {
        if self.samples.len() == self.cap {
            self.samples.pop_front();
        }
        self.samples.push_back((at, v));
    }

    pub fn latest(&self) -> Option<f32> {
        self.samples.back().map(|(_, v)| *v)
    }

    /// The newest value, unless it is older than [`MAX_AGE`].
    pub fn fresh(&self, now: Instant) -> Option<f32> {
        let (at, v) = self.samples.back()?;
        (now.saturating_duration_since(*at) <= MAX_AGE).then_some(*v)
    }

    /// `(seconds ago, value)` for the samples within [`WINDOW`] of `now`.
    pub fn points(&self, now: Instant) -> Vec<(f32, f32)> {
        self.samples
            .iter()
            .map(|(at, v)| (now.saturating_duration_since(*at), *v))
            .filter(|(ago, _)| *ago <= WINDOW)
            .map(|(ago, v)| (ago.as_secs_f32(), v))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn hwmon(name: &str, sensors: &[(&str, &[(&str, &str)])]) -> PathBuf {
        let root =
            std::env::temp_dir().join(format!("tdp-core-hwmon-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        for (dir, files) in sensors {
            fs::create_dir_all(root.join(dir)).unwrap();
            for (f, v) in *files {
                fs::write(root.join(dir).join(f), v).unwrap();
            }
        }
        root
    }

    #[test]
    fn finds_k10temp_among_sensors() {
        let root = hwmon(
            "found",
            &[
                (
                    "hwmon0",
                    &[("name", "acpitz\n"), ("temp1_input", "30000\n")],
                ),
                (
                    "hwmon1",
                    &[("name", "k10temp\n"), ("temp1_input", "49875\n")],
                ),
            ],
        );
        let p = find_k10temp(&root).unwrap();
        assert_eq!(read_temp_c(&p), Some(49.875));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn missing_k10temp_returns_none() {
        let root = hwmon("missing", &[("hwmon0", &[("name", "acpitz\n")])]);
        assert_eq!(find_k10temp(&root), None);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn info_readings() {
        let info =
            crate::ryzenadj::parse_info("| SOCKET POWER | 4.5 | |\n| THM VALUE CORE | 61.0 | |\n");
        assert_eq!(
            (power_from_info(&info), temp_from_info(&info)),
            (Some(4.5), Some(61.0))
        );
    }

    #[test]
    fn stale_latest_is_hidden() {
        let t0 = Instant::now();
        let mut h = History::new(3);
        assert_eq!(h.fresh(t0), None);
        h.push(t0, 4.5);
        assert_eq!(h.fresh(t0 + Duration::from_secs(5)), Some(4.5));
        assert_eq!(h.fresh(t0 + MAX_AGE + Duration::from_secs(1)), None);
    }

    #[test]
    fn power_falls_back_when_socket_power_is_missing() {
        // Picasso (Ryzen 3000 mobile) has no SOCKET POWER row.
        let info =
            crate::ryzenadj::parse_info("| STAPM VALUE | 5.0 | |\n| PPT VALUE FAST | 3.8 | |\n");
        assert_eq!(power_from_info(&info), Some(3.8));
    }

    #[test]
    fn history_rebuilds_from_points() {
        let t0 = Instant::now();
        let now = t0 + Duration::from_secs(10);
        let h = History::from_points(3, now, &[(30.0, 1.0), (10.0, 2.0), (0.0, 3.0)]);
        assert_eq!(h.latest(), Some(3.0));
        let back = h.points(now);
        assert_eq!(back.len(), 3);
        for ((ago, v), (want_ago, want_v)) in
            back.iter().zip([(30.0, 1.0), (10.0, 2.0), (0.0, 3.0)])
        {
            assert!((ago - want_ago).abs() < 0.01 && (v - want_v).abs() < f32::EPSILON);
        }
        // Oldest dropped when over capacity.
        let h = History::from_points(2, now, &[(30.0, 1.0), (10.0, 2.0), (0.0, 3.0)]);
        assert_eq!(h.points(now).len(), 2);
    }

    fn cpu_root(name: &str, files: &[(&str, &str)]) -> PathBuf {
        let root = std::env::temp_dir().join(format!("tdp-core-cpu-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        for (f, v) in files {
            let p = root.join(f);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, v).unwrap();
        }
        root
    }

    #[test]
    fn clock_is_mean_of_cores() {
        let root = cpu_root(
            "mean",
            &[
                ("cpu0/cpufreq/scaling_cur_freq", "2000000\n"),
                ("cpu1/cpufreq/scaling_cur_freq", "3000000\n"),
                ("cpufreq/scaling_cur_freq", "9000000\n"),
                ("cpuidle/scaling_cur_freq", "9000000\n"),
            ],
        );
        assert_eq!(read_clock_ghz(&root), Some(2.5));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn max_clock_is_largest() {
        let root = cpu_root(
            "max",
            &[
                ("cpu0/cpufreq/cpuinfo_max_freq", "3700000\n"),
                ("cpu1/cpufreq/cpuinfo_max_freq", "3600000\n"),
            ],
        );
        assert!((max_clock_ghz(&root).unwrap() - 3.7).abs() < 1e-4);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn clock_none_without_cpufreq() {
        let root = cpu_root("none", &[("cpu0/online", "1\n")]);
        assert_eq!(read_clock_ghz(&root), None);
        assert_eq!(max_clock_ghz(&root), None);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn cpu_times_parse() {
        let stat = "cpu  100 0 50 800 50 0 0 0 0 0\ncpu0 1 2 3 4 5 6 7 8\n";
        assert_eq!(
            read_cpu_times(stat),
            Some(CpuTimes {
                idle: 850,
                total: 1000
            })
        );
    }

    #[test]
    fn usage_from_two_reads() {
        let prev = CpuTimes {
            idle: 850,
            total: 1000,
        };
        let cur = CpuTimes {
            idle: 900,
            total: 1200,
        };
        assert_eq!(usage_percent(prev, cur), Some(75.0));
    }

    #[test]
    fn usage_none_on_zero_delta() {
        let t = CpuTimes {
            idle: 850,
            total: 1000,
        };
        assert_eq!(usage_percent(t, t), None);
        let back = CpuTimes {
            idle: 800,
            total: 900,
        };
        assert_eq!(usage_percent(t, back), None);
    }

    #[test]
    fn history_caps_and_windows() {
        let t0 = Instant::now();
        let mut h = History::new(3);
        for (i, v) in [1.0, 2.0, 3.0, 4.0].into_iter().enumerate() {
            h.push(t0 + Duration::from_secs(i as u64), v);
        }
        assert_eq!(h.latest(), Some(4.0));
        assert_eq!(
            h.points(t0 + Duration::from_secs(3)),
            vec![(2.0, 2.0), (1.0, 3.0), (0.0, 4.0)]
        );
        assert_eq!(h.points(t0 + Duration::from_secs(400)), vec![]);
    }

    fn drm_root(name: &str, files: &[(&str, &str)]) -> PathBuf {
        let root = std::env::temp_dir().join(format!("tdp-core-drm-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        for (f, v) in files {
            let p = root.join(f);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, v).unwrap();
        }
        root
    }

    #[test]
    fn finds_boot_amd_gpu_and_skips_non_amd() {
        let root = drm_root(
            "select",
            &[
                ("card0/device/vendor", "0x8086\n"),
                ("card0/device/gpu_busy_percent", "10\n"),
                ("card1/device/vendor", "0x1002\n"),
                ("card1/device/gpu_busy_percent", "50\n"),
                ("card1/device/boot_vga", "0\n"),
                ("card2/device/vendor", "0x1002\n"),
                ("card2/device/gpu_busy_percent", "20\n"),
                ("card2/device/boot_vga", "1\n"),
                ("card2-eDP-1/device/vendor", "0x1002\n"),
                ("renderD128/device/vendor", "0x1002\n"),
            ],
        );
        let dev = find_amd_gpu(&root).unwrap();
        assert_eq!(dev, root.join("card2/device"));
        assert_eq!(read_gpu_usage(&dev), Some(20.0));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn gpu_clock_prefers_hwmon_sclk_and_falls_back_to_pp_dpm_sclk() {
        let root = drm_root(
            "clock",
            &[
                ("card1/device/vendor", "0x1002\n"),
                ("card1/device/gpu_busy_percent", "105\n"),
                ("card1/device/hwmon/hwmon3/freq1_input", "400000000\n"),
                ("card1/device/hwmon/hwmon3/freq1_label", "mclk\n"),
                ("card1/device/hwmon/hwmon4/freq1_input", "1500000000\n"),
                ("card1/device/hwmon/hwmon4/freq1_label", "sclk\n"),
                (
                    "card1/device/pp_dpm_sclk",
                    "0: 200Mhz\n1: 700Mhz *\n2: 1200Mhz\n",
                ),
            ],
        );
        let dev = root.join("card1/device");
        assert_eq!(read_gpu_usage(&dev), Some(100.0));
        assert!((read_gpu_clock_ghz(&dev).unwrap() - 1.5).abs() < 1e-4);

        fs::remove_dir_all(dev.join("hwmon")).unwrap();
        assert!((read_gpu_clock_ghz(&dev).unwrap() - 0.7).abs() < 1e-4);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn cached_sensor_paths_and_proc_stat_first_line() {
        let root = cpu_root(
            "cached-paths",
            &[
                ("cpu0/cpufreq/scaling_cur_freq", "2200000\n"),
                ("cpu1/cpufreq/scaling_cur_freq", "2800000\n"),
            ],
        );
        let paths = find_cpu_freq_paths(&root);
        assert_eq!(paths.len(), 2);
        assert_eq!(read_clock_ghz_from(&paths), Some(2.5));
        fs::remove_dir_all(root).unwrap();

        let drm = drm_root(
            "cached-gpu",
            &[
                ("card1/device/gpu_busy_percent", "45\n"),
                ("card1/device/hwmon/hwmon4/freq1_input", "1200000000\n"),
                ("card1/device/hwmon/hwmon4/freq1_label", "sclk\n"),
            ],
        );
        let dev = drm.join("card1/device");
        assert_eq!(
            read_gpu_usage_from(&dev.join("gpu_busy_percent")),
            Some(45.0)
        );
        let src = find_gpu_clock_source(&dev).unwrap();
        assert!(matches!(src, GpuClockSource::HwmonFreq(_)));
        assert!((read_gpu_clock_from(&src).unwrap() - 1.2).abs() < 1e-4);
        fs::remove_dir_all(drm).unwrap();

        let stat_path = std::env::temp_dir().join(format!("tdp-core-stat-{}", std::process::id()));
        fs::write(
            &stat_path,
            "cpu  100 0 50 800 50 0 0 0 0 0\ncpu0 1 2 3 4 5 6 7 8\n",
        )
        .unwrap();
        assert_eq!(
            read_proc_stat_cpu_times(&stat_path),
            Some(CpuTimes {
                idle: 850,
                total: 1000
            })
        );
        fs::remove_file(stat_path).unwrap();
    }
}
