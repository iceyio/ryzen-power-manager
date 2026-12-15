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
}
