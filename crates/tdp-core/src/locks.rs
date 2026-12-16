//! Other power tools that manage the same CPU settings, so tdpd leaves those
//! settings alone. Only `tlp_files` and `active_units` do I/O.

use crate::cpufreq::Setting;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// Units checked with `systemctl is-active`, and the tool name shown.
pub const UNITS: &[(&str, &str)] = &[
    ("tlp.service", "TLP"),
    ("power-profiles-daemon.service", "power-profiles-daemon"),
    ("tuned-ppd.service", "power-profiles-daemon"),
    ("tuned.service", "tuned"),
    ("auto-cpufreq.service", "auto-cpufreq"),
    ("asusd.service", "asusd"),
    ("cpupower.service", "cpupower"),
    ("system76-power.service", "system76-power"),
];

const ALL: &[Setting] = &[
    Setting::Governor,
    Setting::PowerMode,
    Setting::EnergyPref,
    Setting::Boost,
    Setting::MaxClock,
];

/// What each tool manages. TLP is handled from its config instead.
fn managed_by(unit: &str) -> &'static [Setting] {
    match unit {
        // power-profiles-daemon's amd-pstate driver writes scaling_governor,
        // energy_performance_preference and per-policy boost; its cpufreq
        // driver toggles cpufreq/boost (src/ppd-driver-amd-pstate.c,
        // src/ppd-driver-cpufreq.c).
        "power-profiles-daemon.service" | "tuned-ppd.service" => &[
            Setting::Governor,
            Setting::PowerMode,
            Setting::EnergyPref,
            Setting::Boost,
        ],
        "asusd.service" => &[Setting::PowerMode, Setting::EnergyPref],
        "cpupower.service" => &[Setting::Governor, Setting::MaxClock],
        "tuned.service" | "auto-cpufreq.service" | "system76-power.service" => ALL,
        _ => &[],
    }
}

/// TLP config keys (before the `_ON_*` suffix) per setting.
const TLP_KEYS: &[(&str, Setting)] = &[
    ("CPU_SCALING_GOVERNOR", Setting::Governor),
    ("CPU_BOOST", Setting::Boost),
    ("CPU_ENERGY_PERF_POLICY", Setting::EnergyPref),
    ("CPU_SCALING_MAX_FREQ", Setting::MaxClock),
    ("PLATFORM_PROFILE", Setting::PowerMode),
];
const TLP_SUFFIXES: &[&str] = &["_ON_AC", "_ON_BAT", "_ON_PRF", "_ON_BAL", "_ON_SAV"];

/// The settings TLP's config sets, from the file texts in load order (the
/// last value wins, an empty value is unset). `None` when `TLP_ENABLE=0`.
pub fn tlp_settings(files: &[String]) -> Option<BTreeSet<Setting>> {
    let mut values: BTreeMap<&str, &str> = BTreeMap::new();
    for text in files {
        for line in text.lines() {
            let line = line.trim();
            if line.starts_with('#') {
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let value = value.trim();
            let value = value
                .strip_prefix('"')
                .and_then(|v| v.strip_suffix('"'))
                .unwrap_or(value);
            values.insert(key.trim(), value);
        }
    }
    if values.get("TLP_ENABLE") == Some(&"0") {
        return None;
    }
    let mut set = BTreeSet::new();
    for (key, value) in values {
        if value.is_empty() {
            continue;
        }
        for (prefix, setting) in TLP_KEYS {
            let tail = key.strip_prefix(prefix);
            if tail.is_some_and(|t| TLP_SUFFIXES.contains(&t)) {
                set.insert(*setting);
            }
        }
    }
    Some(set)
}

/// TLP's config texts in load order: `usr/share/tlp/defaults.conf`,
/// `etc/tlp.conf`, then `etc/tlp.d/*.conf` by name. Missing files are skipped.
pub fn tlp_files(root: &Path) -> Vec<String> {
    let mut paths = vec![
        root.join("usr/share/tlp/defaults.conf"),
        root.join("etc/tlp.conf"),
    ];
    if let Ok(dir) = std::fs::read_dir(root.join("etc/tlp.d")) {
        let mut extra: Vec<_> = dir
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x == "conf"))
            .collect();
        extra.sort();
        paths.extend(extra);
    }
    paths
        .iter()
        .filter_map(|p| std::fs::read_to_string(p).ok())
        .collect()
}

/// Locked settings and the tool that manages each. `tlp` is TLP's settings
/// from its config (`None` when TLP is disabled); it only counts while
/// `tlp.service` is active.
pub fn locks(
    active_units: &[String],
    tlp: Option<&BTreeSet<Setting>>,
) -> BTreeMap<Setting, String> {
    let mut out = BTreeMap::new();
    for (unit, tool) in UNITS {
        if !active_units.iter().any(|u| u == unit) {
            continue;
        }
        let settings: Vec<Setting> = if *unit == "tlp.service" {
            tlp.map(|s| s.iter().copied().collect()).unwrap_or_default()
        } else {
            managed_by(unit).to_vec()
        };
        for s in settings {
            out.entry(s).or_insert_with(|| (*tool).to_string());
        }
    }
    out
}

/// The units whose `systemctl is-active` line is `active`. Empty on any error.
pub fn active_units(units: &[&str]) -> Vec<String> {
    let mut cmd = std::process::Command::new("systemctl");
    cmd.arg("is-active").arg("--").args(units);
    let Ok(out) = crate::process::output_with_timeout(&mut cmd, std::time::Duration::from_secs(5))
    else {
        return Vec::new();
    };
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .zip(units)
        .filter(|(state, _)| state.trim() == "active")
        .map(|(_, unit)| (*unit).to_string())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use Setting::*;

    fn set(list: &[Setting]) -> BTreeSet<Setting> {
        list.iter().copied().collect()
    }

    #[test]
    fn tlp_last_value_wins() {
        let files = [
            "CPU_BOOST_ON_AC=1\nPLATFORM_PROFILE_ON_PRF=performance\n".to_string(),
            "CPU_BOOST_ON_AC=\"\"\nCPU_BOOST_ON_BAT=\n".to_string(),
        ];
        assert_eq!(tlp_settings(&files), Some(set(&[PowerMode])));
        let real = ["CPU_SCALING_GOVERNOR_ON_AC=\"performance\"\nCPU_BOOST_ON_BAT=1\n".to_string()];
        assert_eq!(tlp_settings(&real), Some(set(&[Governor, Boost])));
        for suffix in ["PRF", "BAL", "SAV"] {
            let f = [format!("CPU_ENERGY_PERF_POLICY_ON_{suffix}=power\n")];
            assert_eq!(tlp_settings(&f), Some(set(&[EnergyPref])), "{suffix}");
        }
    }

    #[test]
    fn tlp_edge_cases() {
        assert_eq!(
            tlp_settings(&["CPU_BOOST_ON_AC=1\nTLP_ENABLE=0\n".into()]),
            None
        );
        assert_eq!(
            tlp_settings(&["# CPU_BOOST_ON_AC=1\nUSB_AUTOSUSPEND=1\n".into()]),
            Some(set(&[]))
        );
        assert_eq!(
            tlp_settings(&[" CPU_SCALING_MAX_FREQ_ON_AC = 2100000 \n".into()]),
            Some(set(&[MaxClock]))
        );
        let root = std::env::temp_dir().join(format!("tdp-tlp-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("usr/share/tlp")).unwrap();
        std::fs::create_dir_all(root.join("etc")).unwrap();
        std::fs::write(root.join("usr/share/tlp/defaults.conf"), "A=1\n").unwrap();
        std::fs::write(root.join("etc/tlp.conf"), "B=2\n").unwrap();
        assert_eq!(tlp_files(&root), ["A=1\n", "B=2\n"]);
        std::fs::create_dir_all(root.join("etc/tlp.d")).unwrap();
        std::fs::write(root.join("etc/tlp.d/50-b.conf"), "D=4\n").unwrap();
        std::fs::write(root.join("etc/tlp.d/10-a.conf"), "C=3\n").unwrap();
        std::fs::write(root.join("etc/tlp.d/README"), "nope\n").unwrap();
        assert_eq!(tlp_files(&root), ["A=1\n", "B=2\n", "C=3\n", "D=4\n"]);
        std::fs::remove_dir_all(root).unwrap();
    }

    fn units(list: &[&str]) -> Vec<String> {
        list.iter().map(|u| (*u).to_string()).collect()
    }

    fn tools(m: &BTreeMap<Setting, String>) -> Vec<(Setting, &str)> {
        m.iter().map(|(s, t)| (*s, t.as_str())).collect()
    }

    #[test]
    fn lock_table() {
        let ppd = "power-profiles-daemon";
        assert_eq!(
            tools(&locks(&units(&["power-profiles-daemon.service"]), None)),
            [
                (Governor, ppd),
                (PowerMode, ppd),
                (EnergyPref, ppd),
                (Boost, ppd)
            ]
        );
        assert_eq!(tools(&locks(&units(&["tuned-ppd.service"]), None)).len(), 4);
        assert_eq!(locks(&units(&["tuned.service"]), None).len(), 5);
        assert_eq!(locks(&units(&["auto-cpufreq.service"]), None).len(), 5);
        assert_eq!(locks(&units(&["system76-power.service"]), None).len(), 5);
        assert_eq!(
            tools(&locks(&units(&["asusd.service"]), None)),
            [(PowerMode, "asusd"), (EnergyPref, "asusd")]
        );
        assert_eq!(
            tools(&locks(&units(&["cpupower.service"]), None)),
            [(Governor, "cpupower"), (MaxClock, "cpupower")]
        );
        let tlp = set(&[Governor]);
        assert_eq!(
            tools(&locks(&units(&["tlp.service"]), Some(&tlp))),
            [(Governor, "TLP")]
        );
        assert!(locks(&units(&["tlp.service"]), None).is_empty());
        assert!(locks(&[], Some(&tlp)).is_empty());
    }

    #[test]
    fn every_unit_is_known() {
        for (unit, tool) in UNITS {
            assert!(unit.ends_with(".service") && !tool.is_empty());
        }
        assert_eq!(UNITS.len(), 8);
    }
}
