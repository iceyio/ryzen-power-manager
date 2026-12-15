//! `ryzenadj` argument building and `--info` parsing.

use crate::config::Profile;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Builds the ryzenadj argv for a profile (program name excluded).
///
/// Always sets the power limits and temperature target. VDD current limits are
/// added only when the profile sets them. `SoC` rail limits are added only when
/// `allow_soc` is true AND the profile sets them; CPU core values are never
/// reused for the `SoC` rail.
pub fn build_args(p: &Profile, allow_soc: bool) -> Vec<String> {
    let milli = |v: u32| u64::from(v) * 1000;
    let mut args = vec![
        format!("--stapm-limit={}", milli(p.stapm_w)),
        format!("--fast-limit={}", milli(p.fast_w)),
        format!("--slow-limit={}", milli(p.slow_w)),
        format!("--tctl-temp={}", p.temp_c),
    ];
    let mut opt = |flag: &str, amps: Option<u32>| {
        if let Some(a) = amps {
            args.push(format!("--{flag}={}", milli(a)));
        }
    };
    opt("vrm-current", p.vrm_current_a);
    opt("vrmmax-current", p.vrm_max_current_a);
    if allow_soc {
        opt("vrmsoc-current", p.soc_current_a);
        opt("vrmsocmax-current", p.soc_max_current_a);
    }
    args
}

/// Parsed `ryzenadj --info` output. Keys are upper-case table names such as
/// "STAPM LIMIT"; values that are not finite numbers (e.g. "nan") are dropped.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Info {
    pub family: Option<String>,
    pub values: BTreeMap<String, f64>,
}

/// Rows shown in status output, with their units.
pub const SUMMARY_ROWS: &[(&str, &str)] = &[
    ("STAPM LIMIT", "W"),
    ("STAPM VALUE", "W"),
    ("PPT LIMIT FAST", "W"),
    ("PPT VALUE FAST", "W"),
    ("PPT LIMIT SLOW", "W"),
    ("PPT VALUE SLOW", "W"),
    ("THM LIMIT CORE", "°C"),
    ("THM VALUE CORE", "°C"),
    ("TDC LIMIT VDD", "A"),
    ("EDC LIMIT VDD", "A"),
    ("SOCKET POWER", "W"),
];

/// Parses `ryzenadj --info` output, case-insensitively.
pub fn parse_info(out: &str) -> Info {
    let mut info = Info::default();
    for line in out.lines() {
        if let Some((key, value)) = line.split_once(':') {
            if key.trim().eq_ignore_ascii_case("cpu family") {
                info.family = Some(value.trim().to_string());
                continue;
            }
        }
        let cells: Vec<&str> = line.split('|').map(str::trim).collect();
        // "| NAME | VALUE | parameter |" splits into ["", NAME, VALUE, parameter, ""].
        if cells.len() < 4 || cells[1].is_empty() {
            continue;
        }
        if let Ok(v) = cells[2].parse::<f64>() {
            if v.is_finite() {
                info.values.insert(cells[1].to_ascii_uppercase(), v);
            }
        }
    }
    info
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    fn has_soc_flag(args: &[String]) -> bool {
        args.iter().any(|a| a.starts_with("--vrmsoc"))
    }

    #[test]
    fn default_profiles_set_only_power_and_temp() {
        let c = Config::builtin();
        for p in c.profiles.values() {
            let args = build_args(p, false);
            assert_eq!(args.len(), 4, "{args:?}");
            assert!(!args.iter().any(|a| a.starts_with("--vrm")), "{args:?}");
        }
        let args = build_args(&c.profiles["balanced"], false);
        assert_eq!(
            args,
            [
                "--stapm-limit=15000",
                "--fast-limit=20000",
                "--slow-limit=15000",
                "--tctl-temp=90"
            ]
        );
    }

    #[test]
    fn vdd_currents_are_opt_in_and_never_copied_to_soc() {
        let mut p = Config::builtin().profiles["turbo"].clone();
        p.vrm_current_a = Some(60);
        p.vrm_max_current_a = Some(70);
        for allow_soc in [false, true] {
            let args = build_args(&p, allow_soc);
            assert!(args.contains(&"--vrm-current=60000".to_string()));
            assert!(args.contains(&"--vrmmax-current=70000".to_string()));
            assert!(!has_soc_flag(&args), "{args:?}");
        }
    }

    #[test]
    fn soc_limits_need_flag_and_values() {
        let mut p = Config::builtin().profiles["turbo"].clone();
        p.soc_current_a = Some(12);
        p.soc_max_current_a = Some(15);
        assert!(!has_soc_flag(&build_args(&p, false)));
        let args = build_args(&p, true);
        assert!(args.contains(&"--vrmsoc-current=12000".to_string()));
        assert!(args.contains(&"--vrmsocmax-current=15000".to_string()));
    }

    #[test]
    fn parses_info_table_case_insensitively() {
        let out = "\
CPU Family: Picasso
SMU BIOS Interface Version: 5
Version: v0.16.0
PM Table Version: 1e0004
|        Name         |   Value   |     Parameter      |
|---------------------|-----------|--------------------|
| STAPM LIMIT         |    15.000 | stapm-limit        |
| STAPM VALUE         |     3.271 |                    |
| ppt limit fast      |    20.000 | fast-limit         |
| THM LIMIT CORE      |    90.000 | tctl-temp          |
| Socket Power        |     4.500 |                    |
| CCLK Boost SETPOINT |       nan | cclk-setpoint      |
";
        let info = parse_info(out);
        assert_eq!(info.family.as_deref(), Some("Picasso"));
        assert_eq!(info.values["STAPM LIMIT"], 15.0);
        assert_eq!(info.values["PPT LIMIT FAST"], 20.0);
        assert_eq!(info.values["SOCKET POWER"], 4.5);
        assert!(!info.values.contains_key("NAME"));
        assert!(!info.values.contains_key("CCLK BOOST SETPOINT"));
    }

    #[test]
    fn parses_failure_output_as_empty() {
        let info = parse_info("Unable to get memory access in coreboot or iomem=relaxed\n");
        assert!(info.values.is_empty());
    }
}
