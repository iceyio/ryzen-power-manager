//! Live readings: temperature from the kernel's k10temp sensor (no root
//! needed) and power usage from ryzenadj's info table, with a short history
//! for the GUI's graphs.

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
}
