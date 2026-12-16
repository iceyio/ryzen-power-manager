//! AC adapter and battery state from `/sys/class/power_supply`.

use std::path::{Path, PathBuf};

pub const SYSFS_POWER_SUPPLY: &str = "/sys/class/power_supply";

/// Combined AC, battery charge, and discharging draw readings from one pass
/// over `/sys/class/power_supply`.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct PowerSnapshot {
    pub on_ac: Option<bool>,
    pub battery_percent: Option<u8>,
    pub battery_draw_w: Option<f32>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PctMode {
    Skip,
    OffAc,
    Always,
}

fn read_power_inner(root: &Path, pct_mode: PctMode, need_draw_w: bool) -> PowerSnapshot {
    let Ok(entries) = std::fs::read_dir(root) else {
        return PowerSnapshot::default();
    };
    let mut adapter_found = false;
    let mut adapter_online = false;
    let mut batteries: Vec<PathBuf> = Vec::new();

    for entry in entries.flatten() {
        let dir = entry.path();
        if read(&dir.join("scope")).as_deref() == Some("Device") {
            continue;
        }
        match read(&dir.join("type")).as_deref() {
            Some(t) if t == "Mains" || t == "USB" || t.starts_with("USB_") => {
                adapter_found = true;
                if !adapter_online && read(&dir.join("online")).as_deref() == Some("1") {
                    adapter_online = true;
                    if !need_draw_w && pct_mode != PctMode::Always {
                        return PowerSnapshot {
                            on_ac: Some(true),
                            battery_percent: None,
                            battery_draw_w: None,
                        };
                    }
                }
            }
            Some("Battery") => batteries.push(dir),
            _ => {}
        }
    }

    let mut battery_says = None;
    let mut discharging: Vec<PathBuf> = Vec::new();
    if !adapter_found || need_draw_w {
        for dir in &batteries {
            match read(&dir.join("status")).as_deref() {
                Some("Discharging") => {
                    battery_says = Some(false);
                    if need_draw_w {
                        discharging.push(dir.clone());
                    }
                }
                Some("Charging" | "Full" | "Not charging") => {
                    battery_says = battery_says.or(Some(true));
                }
                _ => {}
            }
        }
    }

    let on_ac = if adapter_online {
        Some(true)
    } else if adapter_found {
        Some(false)
    } else {
        battery_says
    };

    let want_pct = match pct_mode {
        PctMode::Skip => false,
        PctMode::OffAc => on_ac == Some(false),
        PctMode::Always => true,
    };
    let battery_percent = if want_pct {
        let mut total = 0_u32;
        let mut count = 0_u32;
        for dir in &batteries {
            if let Some(pct) = read(&dir.join("capacity")).and_then(|s| s.parse::<u8>().ok()) {
                total += u32::from(pct.min(100));
                count += 1;
            }
        }
        (count > 0)
            .then(|| u8::try_from(total / count).ok())
            .flatten()
    } else {
        None
    };

    let battery_draw_w = if need_draw_w {
        let mut total_w = 0.0_f64;
        let mut found = false;
        for dir in &discharging {
            if let Some(w) = single_battery_draw_w(dir) {
                if w.is_finite() && w > 0.0 {
                    total_w += w;
                    found = true;
                }
            }
        }
        #[expect(clippy::cast_possible_truncation, reason = "watts fit in f32")]
        (found && total_w > 0.0).then_some(total_w as f32)
    } else {
        None
    };

    PowerSnapshot {
        on_ac,
        battery_percent,
        battery_draw_w,
    }
}

/// Reads AC state and optionally battery percentage (only when off AC) and
/// discharging draw in watts in a single pass over `root`.
pub fn read_power(root: &Path, need_battery_pct: bool, need_draw_w: bool) -> PowerSnapshot {
    let pct_mode = if need_battery_pct {
        PctMode::OffAc
    } else {
        PctMode::Skip
    };
    read_power_inner(root, pct_mode, need_draw_w)
}

/// Whether the system runs on external power.
///
/// Adapters are supplies of type `Mains` (barrel chargers), `USB`, or
/// `USB_*` (USB-C PD, e.g. `USB_PD`, `USB_C`). Supplies with `scope` =
/// `Device` belong to peripherals and are ignored.
///
/// `Some(true)` if any adapter is online, `Some(false)` if adapters exist but
/// none is online. Without adapter entries, falls back to the system battery's
/// `status` (`Discharging` means battery). `None` if neither tells.
pub fn ac_online(root: &Path) -> Option<bool> {
    read_power_inner(root, PctMode::Skip, false).on_ac
}

/// Charge of the system batteries in percent, averaged over all of them.
/// `None` without a readable system battery.
// shortcut: plain average ignores battery size, fine unless two unequal packs matter.
pub fn battery_percent(root: &Path) -> Option<u8> {
    read_power_inner(root, PctMode::Always, false).battery_percent
}

/// Total battery draw in watts while discharging, summed across system
/// batteries. Returns `None` when no battery is discharging or readable.
pub fn battery_draw_w(root: &Path) -> Option<f32> {
    read_power_inner(root, PctMode::Skip, true).battery_draw_w
}

#[expect(
    clippy::cast_precision_loss,
    reason = "microwatts and microamps/microvolts fit well inside f64"
)]
fn single_battery_draw_w(dir: &Path) -> Option<f64> {
    if let Some(uw) = read(&dir.join("power_now")).and_then(|s| s.parse::<i64>().ok()) {
        return Some(uw.unsigned_abs() as f64 / 1_000_000.0);
    }
    let ua = read(&dir.join("current_now")).and_then(|s| s.parse::<i64>().ok())?;
    let uv = read(&dir.join("voltage_now")).and_then(|s| s.parse::<u64>().ok())?;
    Some((ua.unsigned_abs() as f64) * (uv as f64) / 1_000_000_000_000.0)
}

fn read(p: &Path) -> Option<String> {
    std::fs::read_to_string(p)
        .map(|s| s.trim().to_string())
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;

    type Supply<'a> = (&'a str, &'a [(&'a str, &'a str)]);

    fn supply_root(name: &str, supplies: &[Supply]) -> PathBuf {
        let root = std::env::temp_dir().join(format!("tdp-power-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        for (dir, files) in supplies {
            let d = root.join(dir);
            fs::create_dir_all(&d).unwrap();
            for (file, value) in *files {
                fs::write(d.join(file), format!("{value}\n")).unwrap();
            }
        }
        root
    }

    const BAT_DISCHARGING: Supply = ("BAT0", &[("type", "Battery"), ("status", "Discharging")]);
    const BAT_CHARGING: Supply = ("BAT0", &[("type", "Battery"), ("status", "Charging")]);

    fn mains(online: &str) -> Supply<'_> {
        match online {
            "1" => ("AC", &[("type", "Mains"), ("online", "1")]),
            _ => ("AC", &[("type", "Mains"), ("online", "0")]),
        }
    }

    #[test]
    fn detects_ac_state() {
        let cases: &[(&str, &[Supply], Option<bool>)] = &[
            ("mains-on", &[mains("1"), BAT_DISCHARGING], Some(true)),
            ("mains-off", &[mains("0"), BAT_CHARGING], Some(false)),
            (
                "two-mains",
                &[
                    ("ADP0", &[("type", "Mains"), ("online", "0")]),
                    ("ADP1", &[("type", "Mains"), ("online", "1")]),
                ],
                Some(true),
            ),
            (
                "usb-c-on",
                &[
                    mains("0"),
                    (
                        "ucsi-source-psy-USBC000:001",
                        &[("type", "USB"), ("online", "1")],
                    ),
                ],
                Some(true),
            ),
            (
                "usb-c-only-off",
                &[
                    (
                        "ucsi-source-psy-USBC000:001",
                        &[("type", "USB"), ("online", "0")],
                    ),
                    BAT_CHARGING,
                ],
                Some(false),
            ),
            (
                "usb-pd-on",
                &[
                    mains("0"),
                    (
                        "CROS_USBPD_CHARGER0",
                        &[("type", "USB_PD"), ("online", "1")],
                    ),
                ],
                Some(true),
            ),
            (
                "usb-c-off",
                &[
                    ("tcpm-source", &[("type", "USB_C"), ("online", "0")]),
                    BAT_CHARGING,
                ],
                Some(false),
            ),
            (
                "peripheral-ignored",
                &[
                    mains("0"),
                    (
                        "hid-mouse",
                        &[("type", "USB"), ("scope", "Device"), ("online", "1")],
                    ),
                ],
                Some(false),
            ),
            ("battery-discharging", &[BAT_DISCHARGING], Some(false)),
            ("battery-charging", &[BAT_CHARGING], Some(true)),
            (
                "battery-full",
                &[("BAT0", &[("type", "Battery"), ("status", "Full")])],
                Some(true),
            ),
            (
                "battery-unknown",
                &[("BAT0", &[("type", "Battery"), ("status", "Unknown")])],
                None,
            ),
            ("empty", &[], None),
        ];
        for (name, supplies, want) in cases {
            let root = supply_root(name, supplies);
            assert_eq!(ac_online(&root), *want, "{name}");
            fs::remove_dir_all(root).unwrap();
        }
        assert_eq!(ac_online(Path::new("/nonexistent/power")), None);
    }

    #[test]
    fn reads_battery_percent() {
        const BAT0: Supply = ("BAT0", &[("type", "Battery"), ("capacity", "40")]);
        const BAT1: Supply = ("BAT1", &[("type", "Battery"), ("capacity", "60")]);
        let cases: &[(&str, &[Supply], Option<u8>)] = &[
            ("one", &[mains("0"), BAT0], Some(40)),
            ("two", &[BAT0, BAT1], Some(50)),
            (
                "peripheral-ignored",
                &[
                    BAT0,
                    (
                        "hid-mouse-battery",
                        &[("type", "Battery"), ("scope", "Device"), ("capacity", "5")],
                    ),
                ],
                Some(40),
            ),
            ("no-capacity", &[BAT_DISCHARGING], None),
            ("none", &[mains("1")], None),
        ];
        for (name, supplies, want) in cases {
            let root = supply_root(&format!("pct-{name}"), supplies);
            assert_eq!(battery_percent(&root), *want, "{name}");
            fs::remove_dir_all(root).unwrap();
        }
    }

    #[test]
    fn reads_battery_draw_watts() {
        let bat_power: Supply = (
            "BAT0",
            &[
                ("type", "Battery"),
                ("status", "Discharging"),
                ("power_now", "18400000"),
            ],
        );
        let bat_curr_neg: Supply = (
            "BAT1",
            &[
                ("type", "Battery"),
                ("status", "Discharging"),
                ("current_now", "-1500000"),
                ("voltage_now", "12000000"),
            ],
        );
        let bat_charging: Supply = (
            "BAT0",
            &[
                ("type", "Battery"),
                ("status", "Charging"),
                ("power_now", "25000000"),
            ],
        );
        let bat_full: Supply = (
            "BAT0",
            &[
                ("type", "Battery"),
                ("status", "Full"),
                ("power_now", "1000000"),
            ],
        );
        let bat_not_charging: Supply = (
            "BAT0",
            &[
                ("type", "Battery"),
                ("status", "Not charging"),
                ("power_now", "1000000"),
            ],
        );
        let bat_zero: Supply = (
            "BAT0",
            &[
                ("type", "Battery"),
                ("status", "Discharging"),
                ("power_now", "0"),
            ],
        );
        let dev_bat: Supply = (
            "hid-mouse-battery",
            &[
                ("type", "Battery"),
                ("scope", "Device"),
                ("status", "Discharging"),
                ("power_now", "500000"),
            ],
        );

        let cases: &[(&str, &[Supply], Option<f32>)] = &[
            ("power-now", &[mains("0"), bat_power], Some(18.4)),
            ("current-voltage-neg", &[bat_curr_neg], Some(18.0)),
            ("two-discharging", &[bat_power, bat_curr_neg], Some(36.4)),
            ("charging-ignored", &[bat_charging], None),
            ("full-ignored", &[bat_full], None),
            ("not-charging-ignored", &[bat_not_charging], None),
            ("zero-ignored", &[bat_zero], None),
            ("device-ignored", &[dev_bat], None),
        ];
        for (name, supplies, want) in cases {
            let root = supply_root(&format!("draw-{name}"), supplies);
            let got = battery_draw_w(&root);
            match (got, *want) {
                (Some(g), Some(w)) => assert!((g - w).abs() < 1e-4, "{name}: got {g}, want {w}"),
                _ => assert_eq!(got, *want, "{name}"),
            }
            fs::remove_dir_all(root).unwrap();
        }
    }

    #[test]
    fn read_power_combines_and_skips_lazily() {
        let bat: Supply = (
            "BAT0",
            &[
                ("type", "Battery"),
                ("status", "Discharging"),
                ("capacity", "42"),
                ("power_now", "12500000"),
            ],
        );
        let root_off = supply_root("read-power-off", &[mains("0"), bat]);
        let snap = read_power(&root_off, true, true);
        assert_eq!(snap.on_ac, Some(false));
        assert_eq!(snap.battery_percent, Some(42));
        assert!((snap.battery_draw_w.unwrap() - 12.5).abs() < 1e-4);

        let snap_no_extras = read_power(&root_off, false, false);
        assert_eq!(snap_no_extras.on_ac, Some(false));
        assert_eq!(snap_no_extras.battery_percent, None);
        assert_eq!(snap_no_extras.battery_draw_w, None);
        fs::remove_dir_all(root_off).unwrap();

        let root_on = supply_root("read-power-on", &[mains("1"), bat]);
        let snap_on = read_power(&root_on, true, false);
        assert_eq!(snap_on.on_ac, Some(true));
        assert_eq!(snap_on.battery_percent, None);
        assert_eq!(snap_on.battery_draw_w, None);
        fs::remove_dir_all(root_on).unwrap();
    }
}
