//! Human-readable formatting. Pure functions returning strings, so they can be tested.

use crate::DetectReport;
use std::fmt::Write;
use tdp_core::ipc::{ProfileSummary, Status};
use tdp_core::mode::Mode;
use tdp_core::ryzenadj::SUMMARY_ROWS;

pub fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

pub fn status(s: &Status, with_info: bool, now: u64) -> String {
    let mut o = String::new();
    let power = match s.on_ac {
        Some(true) => "on AC",
        Some(false) => "on battery",
        None => "no AC adapter found",
    };
    let mode = match s.mode {
        Mode::Auto => "auto",
        Mode::Manual => "manual",
    };
    let _ = writeln!(o, "Profile:    {}", s.active_profile);
    let _ = writeln!(o, "Mode:       {mode} ({power})");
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
    use tdp_core::cpu::CpuClass;
    use tdp_core::ipc::ApplyRecord;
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
                error: None,
            }),
            info: Some(Info {
                family: Some("Picasso".into()),
                values: [("STAPM LIMIT".to_string(), 8.0)].into(),
            }),
            apply_pending: false,
            info_error: None,
        }
    }

    #[test]
    fn status_text() {
        let text = status(&sample(), true, 112);
        assert!(text.contains("Mode:       auto (on battery)"), "{text}");
        assert!(text.contains("silent (ac change, 12 s ago): ok"), "{text}");
        assert!(text.contains("STAPM LIMIT         8.00 W"), "{text}");
        assert!(!status(&sample(), false, 112).contains("Live values"));
    }

    #[test]
    fn status_shows_info_error() {
        let mut s = sample();
        s.info = None;
        s.info_error = Some("needs ryzen_smu".into());
        assert!(status(&s, true, 100).contains("Live values unavailable: needs ryzen_smu"));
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
