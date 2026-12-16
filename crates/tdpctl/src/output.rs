//! Human-readable formatting. Pure functions returning strings, so they can be tested.

use crate::DetectReport;
use std::fmt::Write;
use tdp_core::access::PowerAccess;
use tdp_core::config::Profile;
use tdp_core::cpufreq::Setting;
use tdp_core::ipc::{ProfileSummary, Status};
use tdp_core::ryzenadj::SUMMARY_ROWS;

/// The settings a profile sets, one comma-separated list each for the CPU
/// and everything else, leaving out what it does not set.
fn profile_settings(p: &Profile) -> (Vec<String>, Vec<String>) {
    let mut cpu = Vec::new();
    let mut other = Vec::new();
    if let Some(v) = &p.governor {
        cpu.push(format!("governor {v}"));
    }
    if let Some(v) = &p.power_mode {
        cpu.push(format!("power mode {v}"));
    }
    if let Some(v) = &p.energy_pref {
        cpu.push(format!("energy preference {v}"));
    }
    if let Some(v) = p.boost {
        cpu.push(format!("boost {}", if v { "on" } else { "off" }));
    }
    if let Some(v) = p.max_clock_mhz {
        cpu.push(format!("max clock {v} MHz"));
    }
    match (p.gfx_min_mhz, p.gfx_max_mhz) {
        (Some(lo), Some(hi)) => other.push(format!("graphics clock {lo}-{hi} MHz")),
        (Some(lo), None) => other.push(format!("graphics clock from {lo} MHz")),
        (None, Some(hi)) => other.push(format!("graphics clock up to {hi} MHz")),
        (None, None) => {}
    }
    if let Some(v) = p.undervolt {
        other.push(format!("undervolt {v}"));
    }
    if let Some(v) = p.skin_temp_c {
        other.push(format!("skin temperature {v} °C"));
    }
    if let Some(v) = p.apu_power_w {
        other.push(format!("APU power {v} W"));
    }
    (cpu, other)
}

fn setting_name(s: Setting) -> &'static str {
    match s {
        Setting::Governor => "governor",
        Setting::PowerMode => "power mode",
        Setting::EnergyPref => "energy preference",
        Setting::Boost => "boost",
        Setting::MaxClock => "max clock",
    }
}

/// "governor, boost (TLP); power mode (ppd)": the settings each tool manages.
fn locked_text(locks: &std::collections::BTreeMap<Setting, String>) -> String {
    let mut tools: Vec<(&str, Vec<&str>)> = Vec::new();
    for (setting, tool) in locks {
        match tools.iter_mut().find(|(t, _)| t == tool) {
            Some((_, names)) => names.push(setting_name(*setting)),
            None => tools.push((tool, vec![setting_name(*setting)])),
        }
    }
    tools
        .iter()
        .map(|(tool, names)| format!("{} ({tool})", names.join(", ")))
        .collect::<Vec<_>>()
        .join("; ")
}

fn access_label(a: PowerAccess) -> Option<&'static str> {
    match a {
        PowerAccess::Available => None,
        PowerAccess::SecureBoot => Some("Blocked by Secure Boot"),
        PowerAccess::RestartPending => Some("Restart to enable"),
        PowerAccess::NotSetUp => Some("Run Repair to enable"),
    }
}

/// `profile` is the active profile from the config, for the settings lines.
pub fn status(s: &Status, with_info: bool, now: u64, profile: Option<&Profile>) -> String {
    let mut o = String::new();
    let power = match s.on_ac {
        Some(true) => "on AC",
        Some(false) => "on battery",
        None => "no AC adapter found",
    };
    let _ = writeln!(o, "Profile:    {}", s.active_profile);
    let _ = writeln!(o, "Mode:       {} ({power})", s.mode);
    let _ = writeln!(o, "CPU:        {} [{}]", s.cpu_model, s.cpu_class);
    if let Some(a) = &s.last_apply {
        let ago = now.saturating_sub(a.at_unix);
        let result = a
            .error
            .as_deref()
            .map_or("ok".to_string(), |e| format!("FAILED: {e}"));
        let _ = writeln!(
            o,
            "Last apply: {} ({}, {ago} s ago): {result}",
            a.profile, a.reason
        );
    }
    if let Some(a) = &s.last_apply {
        if let Some(e) = &a.extra_error {
            let _ = writeln!(o, "Extra flags FAILED: {e}");
        }
        if !a.cpu_errors.is_empty() {
            let _ = writeln!(o, "CPU settings FAILED: {}", a.cpu_errors.join("; "));
        }
        if !a.skipped.is_empty() {
            let _ = writeln!(o, "Skipped:   {}", a.skipped.join("; "));
        }
    }
    if let Some(p) = profile {
        let (cpu, other) = profile_settings(p);
        if !cpu.is_empty() {
            let _ = writeln!(o, "CPU tuning: {}", cpu.join(", "));
        }
        if !other.is_empty() {
            let _ = writeln!(o, "Extras:     {}", other.join(", "));
        }
    }
    if !s.locks.is_empty() {
        let _ = writeln!(o, "Locked:    {}", locked_text(&s.locks));
    }
    let why = s.power_access.filter(|_| s.limits_unavailable());
    if let Some(why) = why.and_then(access_label) {
        let _ = writeln!(o, "Power limits: unavailable ({why})");
    }
    if s.apply_pending {
        let _ = writeln!(o, "Pending:    {} applies within 2 s", s.active_profile);
    }
    if s.dry_run {
        let _ = writeln!(o, "Dry run:    yes, ryzenadj is not being run");
    }
    if with_info {
        match (&s.info, &s.info_error) {
            (Some(info), _) => {
                let family = info.family.as_deref().unwrap_or("unknown family");
                let _ = writeln!(o, "\nLive values (ryzenadj --info, {family}):");
                for (key, unit) in SUMMARY_ROWS {
                    if let Some(v) = info.values.get(*key) {
                        let _ = writeln!(o, "  {key:<16} {v:>7.2} {unit}");
                    }
                }
            }
            (None, Some(e)) => {
                let _ = writeln!(o, "\nLive values unavailable: {e}");
            }
            (None, None) => {}
        }
    }
    o
}

pub fn profiles(list: &[ProfileSummary]) -> String {
    let mut o = format!(
        "  {:<14} {:>6} {:>6} {:>6} {:>6}\n",
        "PROFILE", "STAPM", "SLOW", "FAST", "TEMP"
    );
    for p in list {
        let mark = if p.active { '*' } else { ' ' };
        let _ = writeln!(
            o,
            "{mark} {:<14} {:>4} W {:>4} W {:>4} W {:>3} °C",
            p.name, p.stapm_w, p.slow_w, p.fast_w, p.temp_c
        );
    }
    o
}

pub fn detect(r: &DetectReport) -> String {
    let mut o = String::new();
    let _ = writeln!(o, "CPU:      {}", r.cpu.model);
    let _ = writeln!(o, "Class:    {}", r.cpu.class);
    if let Some(e) = &r.envelope {
        let source = r
            .config
            .as_deref()
            .map_or("built-in defaults".to_string(), |c| {
                format!("defaults + overrides from {c}")
            });
        let _ = writeln!(o, "Envelope ({source}; project defaults, not AMD specs):");
        let _ = writeln!(o, "  STAPM          {}–{} W", e.stapm_min_w, e.stapm_max_w);
        let _ = writeln!(o, "  fast PPT       up to {} W", e.fast_max_w);
        let _ = writeln!(o, "  temperature    {}–{} °C", e.temp_min_c, e.temp_max_c);
        let _ = writeln!(o, "  VDD current    up to {} A", e.current_max_a);
        let _ = writeln!(o, "  SoC current    up to {} A", e.soc_current_max_a);
    }
    if let Some(f) = &r.family {
        let _ = writeln!(o, "Family:   {f}");
    }
    if let Some(d) = &r.cpufreq_driver {
        let _ = writeln!(o, "cpufreq driver: {d}");
    }
    if !r.supported && r.envelope.is_some() {
        let _ = writeln!(o, "Note:     forced via [advanced] force = true");
    }
    if let Some(n) = &r.note {
        let _ = writeln!(o, "Note:     {n}");
    }
    o
}

#[cfg(test)]
mod tests {
    use super::*;
    use tdp_core::config::Config;
    use tdp_core::cpu::CpuClass;
    use tdp_core::ipc::ApplyRecord;
    use tdp_core::mode::Mode;
    use tdp_core::ryzenadj::Info;

    fn sample() -> Status {
        Status {
            mode: Mode::Auto,
            active_profile: "silent".into(),
            on_ac: Some(false),
            cpu_model: "AMD Ryzen 5 3500U".into(),
            cpu_class: CpuClass::U,
            dry_run: false,
            last_apply: Some(ApplyRecord {
                profile: "silent".into(),
                reason: "ac change".into(),
                at_unix: 100,
                ..Default::default()
            }),
            info: Some(Info {
                family: Some("Picasso".into()),
                values: [("STAPM LIMIT".to_string(), 8.0)].into(),
            }),
            apply_pending: false,
            info_error: None,
            cpu_family: None,
            capabilities: tdp_core::ipc::Capabilities::default(),
            stock_governor: None,
            stock_power_mode: None,
            stock_energy_pref: None,
            stock_boost: None,
            locks: std::collections::BTreeMap::new(),
            power_access: None,
        }
    }

    #[test]
    fn status_text() {
        let text = status(&sample(), true, 112, None);
        assert!(text.contains("Mode:       auto (on battery)"), "{text}");
        assert!(text.contains("silent (ac change, 12 s ago): ok"), "{text}");
        assert!(text.contains("STAPM LIMIT         8.00 W"), "{text}");
        assert!(!status(&sample(), false, 112, None).contains("Live values"));
    }

    #[test]
    fn status_shows_locks_and_access() {
        let mut s = sample();
        s.locks.insert(Setting::Governor, "TLP".into());
        s.locks.insert(Setting::Boost, "TLP".into());
        s.locks
            .insert(Setting::PowerMode, "power-profiles-daemon".into());
        s.power_access = Some(PowerAccess::SecureBoot);
        let a = s.last_apply.as_mut().unwrap();
        a.extra_error = Some("bad flag".into());
        a.skipped = vec!["CPU governor: not offered".into(), "boost: x".into()];
        let p = Profile {
            governor: Some("powersave".into()),
            boost: Some(false),
            max_clock_mhz: Some(2800),
            undervolt: Some(-10),
            ..Config::builtin().profiles["balanced"].clone()
        };
        let text = status(&s, false, 112, Some(&p));
        for want in [
            "Locked:    governor, boost (TLP); power mode (power-profiles-daemon)",
            "Skipped:   CPU governor: not offered; boost: x",
            "Power limits: unavailable (Blocked by Secure Boot)",
            "Extra flags FAILED: bad flag",
            "CPU tuning: governor powersave, boost off, max clock 2800 MHz",
            "Extras:     undervolt -10",
        ] {
            assert!(text.contains(want), "{want}\n{text}");
        }
        // Quiet when there is nothing to say.
        let mut s = sample();
        s.power_access = Some(PowerAccess::Available);
        let text = status(&s, false, 112, None);
        for no in [
            "Locked",
            "Skipped",
            "Power limits",
            "Extra flags",
            "CPU tuning",
        ] {
            assert!(!text.contains(no), "{no}\n{text}");
        }
    }

    #[test]
    fn power_limits_line_only_when_not_applied() {
        let mut s = sample();
        s.power_access = Some(PowerAccess::NotSetUp);
        let text = status(&s, false, 112, None);
        assert!(!text.contains("Power limits"), "limits applied\n{text}");
        s.last_apply.as_mut().unwrap().error = Some("boom".into());
        let text = status(&s, false, 112, None);
        assert!(
            text.contains("Power limits: unavailable (Run Repair to enable)"),
            "{text}"
        );
    }

    #[test]
    fn status_shows_info_error() {
        let mut s = sample();
        s.info = None;
        s.info_error = Some("needs ryzen_smu".into());
        assert!(status(&s, true, 100, None).contains("Live values unavailable: needs ryzen_smu"));
    }

    #[test]
    fn profiles_table_marks_active() {
        let p = ProfileSummary {
            name: "balanced".into(),
            stapm_w: 15,
            slow_w: 15,
            fast_w: 20,
            temp_c: 90,
            active: true,
        };
        let text = profiles(&[p]);
        assert!(
            text.lines().nth(1).unwrap().starts_with("* balanced"),
            "{text}"
        );
    }
}
