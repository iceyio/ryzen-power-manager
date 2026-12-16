//! CPU settings written through sysfs: governor, ACPI `platform_profile`,
//! amd-pstate energy preference, boost and the maximum clock.
//!
//! `root` is the file-system root (`/` in production, a temp dir in tests).

use crate::config::Profile;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// A sysfs setting, declared in apply order: amd-pstate rejects EPP writes
/// under the `performance` governor, and newer kernels let a
/// `platform_profile` write change EPP.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Setting {
    Governor,
    PowerMode,
    EnergyPref,
    Boost,
    MaxClock,
}

/// What this machine offers.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CpuCaps {
    pub driver: Option<String>,
    pub power_modes: Vec<String>,
    pub energy_prefs: Vec<String>,
    pub governors: Vec<String>,
    pub boost: bool,
    /// (min, max) in MHz.
    pub clock_mhz: Option<(u32, u32)>,
}

/// Lines for settings that were not applied, and write errors.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CpuApply {
    pub skipped: Vec<String>,
    pub errors: Vec<String>,
}

const PROFILE: &str = "sys/firmware/acpi/platform_profile";
const CPUFREQ: &str = "sys/devices/system/cpu/cpufreq";

fn read(path: &Path) -> Option<String> {
    Some(std::fs::read_to_string(path).ok()?.trim().to_owned())
}

fn words(path: &Path) -> Vec<String> {
    read(path)
        .map(|s| s.split_whitespace().map(str::to_owned).collect())
        .unwrap_or_default()
}

/// `policy0`, `policy1`, ... under the cpufreq directory, in numeric order.
fn policies(root: &Path) -> Vec<PathBuf> {
    let Ok(dir) = std::fs::read_dir(root.join(CPUFREQ)) else {
        return Vec::new();
    };
    let mut found: Vec<(u32, PathBuf)> = dir
        .flatten()
        .filter_map(|e| {
            let n = e
                .file_name()
                .to_str()?
                .strip_prefix("policy")?
                .parse()
                .ok()?;
            Some((n, e.path()))
        })
        .collect();
    found.sort();
    found.into_iter().map(|(_, p)| p).collect()
}

fn read_u32(path: &Path) -> Option<u32> {
    read(path)?.parse().ok()
}

fn max_available_khz(policy_dir: &Path) -> Option<u32> {
    words(&policy_dir.join("scaling_available_frequencies"))
        .into_iter()
        .filter_map(|w| w.parse::<u32>().ok())
        .max()
}

/// Highest writable `scaling_max_freq` (kHz): on `acpi-cpufreq`, `cpuinfo_max_freq`
/// includes boost clocks while `scaling_available_frequencies` caps what may be written.
fn max_writable_khz(policy_dir: &Path) -> Option<u32> {
    match (
        read_u32(&policy_dir.join("cpuinfo_max_freq")),
        max_available_khz(policy_dir),
    ) {
        (Some(c), Some(a)) => Some(c.min(a)),
        (c, a) => c.or(a),
    }
}

/// What `policy0` and the platform profile offer.
pub fn read_caps(root: &Path) -> CpuCaps {
    let p0 = root.join(CPUFREQ).join("policy0");
    let min_mhz = read_u32(&p0.join("cpuinfo_min_freq")).map(|k| k / 1000);
    // amd-pstate lowers cpuinfo_max_freq while boost is off; its own file
    // keeps the boost clock.
    let max_mhz = read_u32(&p0.join("amd_pstate_max_freq"))
        .or_else(|| max_writable_khz(&p0))
        .map(|k| k / 1000);
    CpuCaps {
        driver: read(&p0.join("scaling_driver")),
        power_modes: words(
            &root
                .join(PROFILE)
                .with_file_name("platform_profile_choices"),
        ),
        energy_prefs: words(&p0.join("energy_performance_available_preferences")),
        governors: words(&p0.join("scaling_available_governors")),
        boost: root.join(CPUFREQ).join("boost").exists() || p0.join("boost").exists(),
        clock_mhz: min_mhz.zip(max_mhz),
    }
}

pub fn current_governor(root: &Path) -> Option<String> {
    read(&root.join(CPUFREQ).join("policy0/scaling_governor"))
}

pub fn current_power_mode(root: &Path) -> Option<String> {
    read(&root.join(PROFILE))
}

pub fn current_energy_pref(root: &Path) -> Option<String> {
    read(
        &root
            .join(CPUFREQ)
            .join("policy0/energy_performance_preference"),
    )
}

/// The global boost switch, else policy0's.
pub fn current_boost(root: &Path) -> Option<bool> {
    let global = root.join(CPUFREQ).join("boost");
    let file = if global.exists() {
        global
    } else {
        root.join(CPUFREQ).join("policy0/boost")
    };
    read(&file).map(|v| v != "0")
}

fn write_one(
    name: &str,
    path: &Path,
    value: &str,
    dry_run: bool,
    failed: &mut bool,
    out: &mut CpuApply,
) {
    if read(path).as_deref() == Some(value) {
        return;
    }
    if dry_run {
        log::info!("dry run: write {value} to {}", path.display());
    } else if let Err(e) = std::fs::write(path, value) {
        if !*failed {
            out.errors.push(format!("{name}: {}: {e}", path.display()));
            *failed = true;
        }
    }
}

/// Writes `value` to each of `paths` whose content differs. Only the first
/// failure is reported, so a bad write on 16 policies is one line.
fn write_all(name: &str, paths: &[PathBuf], value: &str, dry_run: bool, out: &mut CpuApply) {
    let mut failed = false;
    for path in paths {
        write_one(name, path, value, dry_run, &mut failed, out);
    }
}

/// True when the machine lists `value`. Reports it as skipped when not.
fn offered(name: &str, value: &str, list: &[String], out: &mut CpuApply) -> bool {
    let ok = list.iter().any(|v| v == value);
    if !ok {
        out.skipped.push(format!("{name}: not offered"));
    }
    ok
}

/// Applies the profile's CPU fields in [`Setting`] order. A `None` field, a
/// locked setting, a missing sysfs file or a value that is already set is left
/// alone. A value the machine does not list is reported and never written.
pub fn apply(root: &Path, p: &Profile, locked: &BTreeSet<Setting>, dry_run: bool) -> CpuApply {
    let mut out = CpuApply::default();
    let caps = read_caps(root);
    let pols = policies(root);
    let per_policy = |file: &str| -> Vec<PathBuf> {
        pols.iter()
            .map(|d| d.join(file))
            .filter(|f| f.exists())
            .collect()
    };
    let wanted = |s: Setting| !locked.contains(&s);

    // The governor in force once this apply is done, for the EPP check.
    let mut governor = current_governor(root);

    if let Some(gov) = p.governor.as_deref().filter(|_| wanted(Setting::Governor)) {
        let files = per_policy("scaling_governor");
        if !files.is_empty() && offered("CPU governor", gov, &caps.governors, &mut out) {
            write_all("CPU governor", &files, gov, dry_run, &mut out);
            governor = Some(gov.to_owned());
        }
    }

    if let Some(mode) = p
        .power_mode
        .as_deref()
        .filter(|_| wanted(Setting::PowerMode))
    {
        let file = root.join(PROFILE);
        if file.exists() && offered("Power mode", mode, &caps.power_modes, &mut out) {
            write_all("Power mode", &[file], mode, dry_run, &mut out);
        }
    }

    if let Some(epp) = p
        .energy_pref
        .as_deref()
        .filter(|_| wanted(Setting::EnergyPref))
    {
        let files = per_policy("energy_performance_preference");
        let pstate = caps
            .driver
            .as_deref()
            .is_some_and(|d| d.starts_with("amd-pstate"));
        if files.is_empty() {
            // Not offered by this driver: the row is hidden anyway.
        } else if pstate && governor.as_deref() == Some("performance") {
            out.skipped
                .push("Energy preference: not used with the performance governor".to_owned());
        } else if offered("Energy preference", epp, &caps.energy_prefs, &mut out) {
            write_all("Energy preference", &files, epp, dry_run, &mut out);
        }
    }

    if let Some(on) = p.boost.filter(|_| wanted(Setting::Boost)) {
        let global = root.join(CPUFREQ).join("boost");
        let files = if global.exists() {
            vec![global]
        } else {
            per_policy("boost")
        };
        write_all(
            "CPU boost",
            &files,
            if on { "1" } else { "0" },
            dry_run,
            &mut out,
        );
    }

    if let Some(mhz) = p.max_clock_mhz.filter(|_| wanted(Setting::MaxClock)) {
        let mut failed = false;
        for dir in &pols {
            let file = dir.join("scaling_max_freq");
            if !file.exists() {
                continue;
            }
            // Without cpuinfo_min_freq only the upper bound applies.
            let hi = max_writable_khz(dir).unwrap_or(u32::MAX);
            let lo = read_u32(&dir.join("cpuinfo_min_freq")).unwrap_or(0).min(hi);
            let khz = mhz.saturating_mul(1000).clamp(lo, hi);
            write_one(
                "Max CPU clock",
                &file,
                &khz.to_string(),
                dry_run,
                &mut failed,
                &mut out,
            );
        }
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    fn fake_sys(name: &str, files: &[(&str, &str)]) -> PathBuf {
        let root =
            std::env::temp_dir().join(format!("tdp-core-cpufreq-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        for (rel, contents) in files {
            let path = root.join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, contents).unwrap();
        }
        root
    }

    const POLICY: &str = "sys/devices/system/cpu/cpufreq/policy";

    /// Two amd-pstate-epp policies plus the platform profile.
    fn base() -> Vec<(String, String)> {
        let mut v = vec![
            (
                "sys/firmware/acpi/platform_profile".to_string(),
                "balanced\n".to_string(),
            ),
            (
                "sys/firmware/acpi/platform_profile_choices".to_string(),
                "low-power balanced performance\n".to_string(),
            ),
            (
                "sys/devices/system/cpu/cpufreq/boost".to_string(),
                "1\n".to_string(),
            ),
        ];
        for n in 0..2 {
            let f = |name: &str, c: &str| (format!("{POLICY}{n}/{name}"), c.to_string());
            v.push(f("scaling_driver", "amd-pstate-epp\n"));
            v.push(f("scaling_governor", "powersave\n"));
            v.push(f("scaling_available_governors", "performance powersave\n"));
            v.push(f("energy_performance_preference", "balance_performance\n"));
            v.push(f(
                "energy_performance_available_preferences",
                "default performance balance_performance balance_power power\n",
            ));
            v.push(f("cpuinfo_min_freq", "400000\n"));
            v.push(f("cpuinfo_max_freq", "4000000\n"));
            v.push(f("scaling_max_freq", "4000000\n"));
        }
        v
    }

    fn tree(name: &str, edits: &[(&str, &str)], drop: &[&str]) -> PathBuf {
        let mut files = base();
        files.retain(|(p, _)| !drop.iter().any(|d| p.ends_with(d)));
        for (p, c) in edits {
            files.retain(|(q, _)| q != p);
            files.push(((*p).to_string(), (*c).to_string()));
        }
        let refs: Vec<(&str, &str)> = files
            .iter()
            .map(|(a, b)| (a.as_str(), b.as_str()))
            .collect();
        fake_sys(name, &refs)
    }

    fn read(root: &Path, rel: &str) -> String {
        fs::read_to_string(root.join(rel))
            .unwrap()
            .trim()
            .to_string()
    }

    fn profile() -> Profile {
        Profile {
            stapm_w: 15,
            slow_w: 15,
            fast_w: 15,
            temp_c: 90,
            vrm_current_a: None,
            vrm_max_current_a: None,
            soc_current_a: None,
            soc_max_current_a: None,
            power_mode: None,
            energy_pref: None,
            governor: None,
            boost: None,
            max_clock_mhz: None,
            undervolt: None,
            gfx_min_mhz: None,
            gfx_max_mhz: None,
            skin_temp_c: None,
            apu_power_w: None,
        }
    }

    fn full() -> Profile {
        Profile {
            power_mode: Some("performance".into()),
            energy_pref: Some("power".into()),
            governor: Some("powersave".into()),
            boost: Some(false),
            max_clock_mhz: Some(2500),
            ..profile()
        }
    }

    #[test]
    fn reads_caps() {
        let root = tree("caps", &[], &[]);
        let caps = read_caps(&root);
        assert_eq!(caps.driver.as_deref(), Some("amd-pstate-epp"));
        assert_eq!(caps.power_modes, ["low-power", "balanced", "performance"]);
        assert_eq!(caps.governors, ["performance", "powersave"]);
        assert_eq!(caps.energy_prefs.len(), 5);
        assert!(caps.boost);
        assert_eq!(caps.clock_mhz, Some((400, 4000)));
        assert_eq!(current_governor(&root).as_deref(), Some("powersave"));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn applies_in_order_to_every_policy() {
        let root = tree("apply", &[], &[]);
        let out = apply(&root, &full(), &BTreeSet::new(), false);
        assert_eq!(out, CpuApply::default());
        assert_eq!(
            read(&root, "sys/firmware/acpi/platform_profile"),
            "performance"
        );
        assert_eq!(read(&root, "sys/devices/system/cpu/cpufreq/boost"), "0");
        for n in 0..2 {
            assert_eq!(
                read(&root, &format!("{POLICY}{n}/scaling_governor")),
                "powersave"
            );
            assert_eq!(
                read(&root, &format!("{POLICY}{n}/energy_performance_preference")),
                "power"
            );
            assert_eq!(
                read(&root, &format!("{POLICY}{n}/scaling_max_freq")),
                "2500000"
            );
        }
        // Clamped to cpuinfo_max_freq.
        let p = Profile {
            max_clock_mhz: Some(9000),
            ..profile()
        };
        apply(&root, &p, &BTreeSet::new(), false);
        assert_eq!(
            read(&root, &format!("{POLICY}1/scaling_max_freq")),
            "4000000"
        );
        // Clamped up to cpuinfo_min_freq, so a 0 MHz value is never written.
        for mhz in [100, 0] {
            let p = Profile {
                max_clock_mhz: Some(mhz),
                ..profile()
            };
            apply(&root, &p, &BTreeSet::new(), false);
            assert_eq!(
                read(&root, &format!("{POLICY}0/scaling_max_freq")),
                "400000"
            );
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn clock_max_from_amd_pstate_when_present() {
        // Boost off: cpuinfo_max_freq drops to the base clock.
        let root = tree(
            "pstate-max",
            &[
                (&format!("{POLICY}0/cpuinfo_max_freq"), "2900000\n"),
                (&format!("{POLICY}0/amd_pstate_max_freq"), "4700000\n"),
            ],
            &[],
        );
        assert_eq!(read_caps(&root).clock_mhz, Some((400, 4700)));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn reads_current_values() {
        let root = tree("current", &[], &[]);
        assert_eq!(current_power_mode(&root).as_deref(), Some("balanced"));
        assert_eq!(
            current_energy_pref(&root).as_deref(),
            Some("balance_performance")
        );
        assert_eq!(current_boost(&root), Some(true));
        fs::remove_dir_all(root).unwrap();
        let root = tree(
            "current-pboost",
            &[(&format!("{POLICY}0/boost"), "0\n")],
            &[
                "cpufreq/boost",
                "platform_profile",
                "energy_performance_preference",
            ],
        );
        assert_eq!(current_boost(&root), Some(false));
        assert_eq!(current_power_mode(&root), None);
        assert_eq!(current_energy_pref(&root), None);
        fs::remove_dir_all(root).unwrap();
        let root = tree("current-noboost", &[], &["cpufreq/boost"]);
        assert_eq!(current_boost(&root), None);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn policy_boost_used_only_without_global_file() {
        let root = tree(
            "pboost",
            &[
                (&format!("{POLICY}0/boost"), "1\n"),
                (&format!("{POLICY}1/boost"), "1\n"),
            ],
            &["cpufreq/boost"],
        );
        let p = Profile {
            boost: Some(false),
            ..profile()
        };
        apply(&root, &p, &BTreeSet::new(), false);
        assert_eq!(read(&root, &format!("{POLICY}0/boost")), "0");
        assert_eq!(read(&root, &format!("{POLICY}1/boost")), "0");
        fs::remove_dir_all(root).unwrap();

        let root = tree("gboost", &[(&format!("{POLICY}0/boost"), "1\n")], &[]);
        apply(&root, &p, &BTreeSet::new(), false);
        assert_eq!(read(&root, "sys/devices/system/cpu/cpufreq/boost"), "0");
        assert_eq!(read(&root, &format!("{POLICY}0/boost")), "1");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn unoffered_value_skipped_rest_written() {
        let root = tree("unoffered", &[], &[]);
        let p = Profile {
            governor: Some("schedutil".into()),
            ..full()
        };
        let out = apply(&root, &p, &BTreeSet::new(), false);
        assert_eq!(out.skipped, ["CPU governor: not offered"]);
        assert_eq!(out.errors, Vec::<String>::new());
        assert_eq!(
            read(&root, &format!("{POLICY}0/scaling_governor")),
            "powersave"
        );
        assert_eq!(
            read(&root, "sys/firmware/acpi/platform_profile"),
            "performance"
        );
        assert_eq!(
            read(&root, &format!("{POLICY}0/energy_performance_preference")),
            "power"
        );
        assert_eq!(read(&root, "sys/devices/system/cpu/cpufreq/boost"), "0");
        assert_eq!(
            read(&root, &format!("{POLICY}0/scaling_max_freq")),
            "2500000"
        );
        fs::remove_dir_all(root).unwrap();

        let root = tree("unoffered-epp", &[], &[]);
        let p = Profile {
            energy_pref: Some("turbo".into()),
            ..profile()
        };
        let out = apply(&root, &p, &BTreeSet::new(), false);
        assert_eq!(out.skipped, ["Energy preference: not offered"]);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn epp_skipped_under_performance_on_amd_pstate() {
        let root = tree("perf", &[], &[]);
        let p = Profile {
            governor: Some("performance".into()),
            energy_pref: Some("power".into()),
            ..profile()
        };
        let out = apply(&root, &p, &BTreeSet::new(), false);
        assert_eq!(out.skipped.len(), 1);
        assert!(
            out.skipped[0].starts_with("Energy preference:"),
            "{:?}",
            out.skipped
        );
        assert_eq!(out.errors, Vec::<String>::new());
        assert_eq!(
            read(&root, &format!("{POLICY}0/scaling_governor")),
            "performance"
        );
        assert_eq!(
            read(&root, &format!("{POLICY}0/energy_performance_preference")),
            "balance_performance"
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn locked_and_missing_fields_untouched() {
        let root = tree("locked", &[], &[]);
        let locked = BTreeSet::from([Setting::Governor, Setting::PowerMode, Setting::MaxClock]);
        let out = apply(&root, &full(), &locked, false);
        assert_eq!(out, CpuApply::default());
        assert_eq!(
            read(&root, &format!("{POLICY}0/scaling_governor")),
            "powersave"
        );
        assert_eq!(
            read(&root, "sys/firmware/acpi/platform_profile"),
            "balanced"
        );
        assert_eq!(
            read(&root, &format!("{POLICY}0/scaling_max_freq")),
            "4000000"
        );
        assert_eq!(
            read(&root, &format!("{POLICY}0/energy_performance_preference")),
            "power"
        );
        assert_eq!(read(&root, "sys/devices/system/cpu/cpufreq/boost"), "0");
        fs::remove_dir_all(root).unwrap();

        let root = tree("none", &[], &[]);
        let out = apply(&root, &profile(), &BTreeSet::new(), false);
        assert_eq!(out, CpuApply::default());
        assert_eq!(
            read(&root, "sys/firmware/acpi/platform_profile"),
            "balanced"
        );
        assert_eq!(read(&root, "sys/devices/system/cpu/cpufreq/boost"), "1");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn no_write_when_equal() {
        let root = tree("equal", &[], &[]);
        // Already at the target values, then made read-only: any write fails.
        apply(&root, &full(), &BTreeSet::new(), false);
        let mut stack = vec![root.clone()];
        while let Some(d) = stack.pop() {
            for e in fs::read_dir(d).unwrap().flatten() {
                let path = e.path();
                if path.is_dir() {
                    stack.push(path);
                } else {
                    fs::set_permissions(path, fs::Permissions::from_mode(0o444)).unwrap();
                }
            }
        }
        let out = apply(&root, &full(), &BTreeSet::new(), false);
        assert_eq!(out, CpuApply::default());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn missing_files_skipped_silently() {
        let root = tree(
            "nofiles",
            &[],
            &["platform_profile", "platform_profile_choices"],
        );
        let p = Profile {
            power_mode: Some("performance".into()),
            ..profile()
        };
        let out = apply(&root, &p, &BTreeSet::new(), false);
        assert_eq!(out, CpuApply::default());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn dry_run_writes_nothing() {
        let root = tree("dry", &[], &[]);
        let out = apply(&root, &full(), &BTreeSet::new(), true);
        assert_eq!(out, CpuApply::default());
        assert_eq!(
            read(&root, "sys/firmware/acpi/platform_profile"),
            "balanced"
        );
        assert_eq!(
            read(&root, &format!("{POLICY}0/scaling_governor")),
            "powersave"
        );
        assert_eq!(
            read(&root, &format!("{POLICY}0/scaling_max_freq")),
            "4000000"
        );
        assert_eq!(read(&root, "sys/devices/system/cpu/cpufreq/boost"), "1");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn max_clock_write_error_reported_once_across_policies() {
        // Root ignores file mode bits, so read-only sysfs writes cannot fail there.
        if unsafe { libc::geteuid() } == 0 {
            return;
        }
        let root = tree("maxclk-err", &[], &[]);
        for n in 0..2 {
            fs::set_permissions(
                root.join(format!("{POLICY}{n}/scaling_max_freq")),
                fs::Permissions::from_mode(0o444),
            )
            .unwrap();
        }
        let p = Profile {
            max_clock_mhz: Some(2500),
            ..profile()
        };
        let out = apply(&root, &p, &BTreeSet::new(), false);
        assert_eq!(out.errors.len(), 1, "{:?}", out.errors);
        assert!(
            out.errors[0].starts_with("Max CPU clock:"),
            "{:?}",
            out.errors
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn scaling_available_frequencies_caps_acpi_cpufreq_clock() {
        let root = tree(
            "acpi-cpufreq",
            &[
                (&format!("{POLICY}0/scaling_driver"), "acpi-cpufreq\n"),
                (&format!("{POLICY}0/cpuinfo_min_freq"), "1400000\n"),
                (&format!("{POLICY}0/cpuinfo_max_freq"), "3700000\n"),
                (
                    &format!("{POLICY}0/scaling_available_frequencies"),
                    "2100000 1700000 1400000\n",
                ),
                (&format!("{POLICY}0/scaling_max_freq"), "2100000\n"),
                (&format!("{POLICY}1/scaling_driver"), "acpi-cpufreq\n"),
                (&format!("{POLICY}1/cpuinfo_min_freq"), "1400000\n"),
                (&format!("{POLICY}1/cpuinfo_max_freq"), "3700000\n"),
                (
                    &format!("{POLICY}1/scaling_available_frequencies"),
                    "2100000 1700000 1400000\n",
                ),
                (&format!("{POLICY}1/scaling_max_freq"), "2100000\n"),
            ],
            &[],
        );
        assert_eq!(read_caps(&root).clock_mhz, Some((1400, 2100)));

        // Already at 2100000: requesting 3700 MHz clamps to 2100000 and skips writing.
        for n in 0..2 {
            fs::set_permissions(
                root.join(format!("{POLICY}{n}/scaling_max_freq")),
                fs::Permissions::from_mode(0o444),
            )
            .unwrap();
        }
        let p = Profile {
            max_clock_mhz: Some(3700),
            ..profile()
        };
        assert_eq!(
            apply(&root, &p, &BTreeSet::new(), false),
            CpuApply::default()
        );

        // Requesting 1700 MHz writes 1700000 when writable.
        for n in 0..2 {
            fs::set_permissions(
                root.join(format!("{POLICY}{n}/scaling_max_freq")),
                fs::Permissions::from_mode(0o644),
            )
            .unwrap();
        }
        let p = Profile {
            max_clock_mhz: Some(1700),
            ..profile()
        };
        apply(&root, &p, &BTreeSet::new(), false);
        assert_eq!(
            read(&root, &format!("{POLICY}0/scaling_max_freq")),
            "1700000"
        );
        assert_eq!(
            read(&root, &format!("{POLICY}1/scaling_max_freq")),
            "1700000"
        );
        fs::remove_dir_all(root).unwrap();
    }
}
