//! AC adapter and battery state from `/sys/class/power_supply`.

use std::path::Path;

pub const SYSFS_POWER_SUPPLY: &str = "/sys/class/power_supply";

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
    let mut adapter_found = false;
    let mut battery_says = None;
    for entry in std::fs::read_dir(root).ok()?.flatten() {
        let dir = entry.path();
        if read(&dir.join("scope")).as_deref() == Some("Device") {
            continue;
        }
        match read(&dir.join("type")).as_deref() {
            Some(t) if t == "Mains" || t == "USB" || t.starts_with("USB_") => {
                adapter_found = true;
                if read(&dir.join("online")).as_deref() == Some("1") {
                    return Some(true);
                }
            }
            Some("Battery") => match read(&dir.join("status")).as_deref() {
                Some("Discharging") => battery_says = Some(false),
                Some("Charging" | "Full" | "Not charging") => {
                    battery_says = battery_says.or(Some(true));
                }
                _ => {}
            },
            _ => {}
        }
    }
    if adapter_found {
        Some(false)
    } else {
        battery_says
    }
}

/// Charge of the system batteries in percent, averaged over all of them.
/// `None` without a readable system battery.
// shortcut: plain average ignores battery size, fine unless two unequal packs matter.
pub fn battery_percent(root: &Path) -> Option<u8> {
    let mut levels = Vec::new();
    for entry in std::fs::read_dir(root).ok()?.flatten() {
        let dir = entry.path();
        if read(&dir.join("scope")).as_deref() == Some("Device")
            || read(&dir.join("type")).as_deref() != Some("Battery")
        {
            continue;
        }
        if let Some(pct) = read(&dir.join("capacity")).and_then(|s| s.parse::<u8>().ok()) {
            levels.push(u32::from(pct.min(100)));
        }
    }
    let count = u32::try_from(levels.len()).ok().filter(|n| *n > 0)?;
    u8::try_from(levels.iter().sum::<u32>() / count).ok()
}

/// Total battery draw in watts while discharging, summed across system
/// batteries. Returns `None` when no battery is discharging or readable.
pub fn battery_draw_w(root: &Path) -> Option<f32> {
    let mut total_w = 0.0_f64;
    let mut found = false;
    for entry in std::fs::read_dir(root).ok()?.flatten() {
        let dir = entry.path();
        if read(&dir.join("scope")).as_deref() == Some("Device")
            || read(&dir.join("type")).as_deref() != Some("Battery")
            || read(&dir.join("status")).as_deref() != Some("Discharging")
        {
            continue;
        }
        if let Some(w) = single_battery_draw_w(&dir) {
            if w.is_finite() && w > 0.0 {
                total_w += w;
                found = true;
            }
        }
    }
    #[expect(clippy::cast_possible_truncation, reason = "watts fit in f32")]
    (found && total_w > 0.0).then_some(total_w as f32)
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
}
