//! AC adapter detection from `/sys/class/power_supply`.

use std::path::Path;

pub const SYSFS_POWER_SUPPLY: &str = "/sys/class/power_supply";

/// `Some(true)` if any `Mains` supply under `root` is online, `Some(false)` if
/// Mains supplies exist but none is online, `None` if there are none.
pub fn ac_online(root: &Path) -> Option<bool> {
    let read = |p: &Path| {
        std::fs::read_to_string(p)
            .map(|s| s.trim().to_string())
            .ok()
    };
    let mut found = false;
    for entry in std::fs::read_dir(root).ok()?.flatten() {
        let dir = entry.path();
        if read(&dir.join("type")).as_deref() != Some("Mains") {
            continue;
        }
        found = true;
        if read(&dir.join("online")).as_deref() == Some("1") {
            return Some(true);
        }
    }
    found.then_some(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;

    fn supply_root(name: &str, supplies: &[(&str, &str, &str)]) -> PathBuf {
        let root = std::env::temp_dir().join(format!("tdp-power-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        for (dir, kind, online) in supplies {
            let d = root.join(dir);
            fs::create_dir_all(&d).unwrap();
            fs::write(d.join("type"), format!("{kind}\n")).unwrap();
            fs::write(d.join("online"), format!("{online}\n")).unwrap();
        }
        fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn detects_ac_state() {
        let on = supply_root("on", &[("AC", "Mains", "1"), ("BAT0", "Battery", "1")]);
        assert_eq!(ac_online(&on), Some(true));
        let off = supply_root("off", &[("AC", "Mains", "0"), ("BAT0", "Battery", "1")]);
        assert_eq!(ac_online(&off), Some(false));
        let none = supply_root("none", &[("BAT0", "Battery", "1")]);
        assert_eq!(ac_online(&none), None);
        let two = supply_root("two", &[("ADP0", "Mains", "0"), ("ADP1", "Mains", "1")]);
        assert_eq!(ac_online(&two), Some(true));
        assert_eq!(ac_online(Path::new("/nonexistent/power")), None);
        for d in [on, off, none, two] {
            fs::remove_dir_all(d).unwrap();
        }
    }
}
