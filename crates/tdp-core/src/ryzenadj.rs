//! `ryzenadj` argument building and `--info` parsing.

use crate::config::Profile;
use crate::envelope::UNDERVOLT_HARD_MIN;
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

/// A ryzenadj setting that only some chip families accept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Feature {
    GfxClock,
    Undervolt,
    SkinTemp,
    ApuPower,
}

// Taken from the per-family switches in RyzenAdj lib/api.c (set_min/max_gfxclk_freq,
// set_coall, set_apu_skin_temp_limit, set_apu_slow_limit). Spellings are what
// `ryzenadj --info` prints (main.c family_name): v0.16+ prints "Phoenix Point",
// v0.14 printed "Phoenix", so both are listed. Mendocino has no name in main.c
// (prints "Unknown") so it never matches in practice.
// https://github.com/FlyGoat/RyzenAdj/blob/master/lib/api.c
const SUPPORT: &[(Feature, &[&str])] = &[
    (Feature::GfxClock, &["Raven", "Picasso", "Dali", "Lucienne"]),
    (
        Feature::Undervolt,
        &[
            "Renoir",
            "Lucienne",
            "Cezanne",
            "Vangogh",
            "Rembrandt",
            "Phoenix Point",
            "Phoenix",
            "Hawk Point",
            "Krackan Point",
            "Strix Point",
            "Strix Halo",
            "Dragon Range",
            "Fire Range",
        ],
    ),
    (
        Feature::SkinTemp,
        &[
            "Renoir",
            "Lucienne",
            "Cezanne",
            "Vangogh",
            "Rembrandt",
            "Mendocino",
            "Phoenix Point",
            "Phoenix",
            "Hawk Point",
        ],
    ),
    (
        Feature::ApuPower,
        &[
            "Renoir",
            "Lucienne",
            "Cezanne",
            "Rembrandt",
            "Phoenix Point",
            "Phoenix",
            "Hawk Point",
            "Krackan Point",
            "Strix Point",
            "Strix Halo",
        ],
    ),
];

fn norm(s: &str) -> String {
    s.chars()
        .filter(|c| !matches!(c, ' ' | '-' | '_'))
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

/// True when `RyzenAdj` accepts `f` on this chip family (as printed by `--info`).
pub fn supports(family: &str, f: Feature) -> bool {
    let fam = norm(family);
    SUPPORT
        .iter()
        .any(|(feat, names)| *feat == f && names.iter().any(|n| norm(n) == fam))
}

/// Value for `--set-coall` (Curve Optimizer, all cores). Negative offsets are
/// sent as `0x100000 - |n|`, zero as `0`. `None` when the family is not in the
/// undervolt table, or the offset is positive or below `UNDERVOLT_HARD_MIN`
/// (the SMU reads the value as 20-bit two's complement, so anything past -0x80000
/// would wrap to an overvolt; the hard floor keeps it far from that).
// Same encoding in every table family: Universal x86 Tuning Utility PresetCommandBuilder.cs
// (APU and Dragon/Fire Range branches), G-Helper RyzenSmu.cs EncodeCurve, RyzenAdj issues
// #296/#302 and #398 (Strix Halo, 0xFFFE2 = -30).
// https://github.com/FlyGoat/RyzenAdj/issues/302
pub fn encode_undervolt(family: &str, offset: i32) -> Option<u32> {
    if !supports(family, Feature::Undervolt) || !(UNDERVOLT_HARD_MIN..=0).contains(&offset) {
        return None;
    }
    Some((0x10_0000 - offset.unsigned_abs()) & 0xF_FFFF)
}

/// Flag that puts the Curve Optimizer back to stock.
pub fn undervolt_reset_arg() -> String {
    "--set-coall=0".to_string()
}

/// Second ryzenadj call: only the new settings the chip family accepts, so an
/// unsupported flag cannot make `RyzenAdj` reject the power limits.
/// `dgpu` gates the APU power limit, which only matters next to an AMD dGPU.
pub fn extra_args(p: &Profile, family: &str, allow_undervolt: bool, dgpu: bool) -> Vec<String> {
    let mut args = Vec::new();
    if supports(family, Feature::GfxClock) {
        if let Some(v) = p.gfx_min_mhz {
            args.push(format!("--min-gfxclk={v}"));
        }
        if let Some(v) = p.gfx_max_mhz {
            args.push(format!("--max-gfxclk={v}"));
        }
    }
    if allow_undervolt {
        if let Some(v) = p.undervolt.and_then(|o| encode_undervolt(family, o)) {
            args.push(format!("--set-coall={v}"));
        }
    }
    if supports(family, Feature::SkinTemp) {
        if let Some(v) = p.skin_temp_c {
            args.push(format!("--apu-skin-temp={v}"));
        }
    }
    if dgpu && supports(family, Feature::ApuPower) {
        if let Some(v) = p.apu_power_w {
            args.push(format!("--apu-slow-limit={}", u64::from(v) * 1000));
        }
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

    fn full_profile() -> Profile {
        let mut p = Config::builtin().profiles["balanced"].clone();
        p.undervolt = Some(-10);
        p.gfx_min_mhz = Some(400);
        p.gfx_max_mhz = Some(1100);
        p.skin_temp_c = Some(45);
        p.apu_power_w = Some(25);
        p
    }

    #[test]
    fn support_table_matches_ryzenadj() {
        use Feature::*;
        let rows: [(Feature, &[&str], &[&str]); 4] = [
            (
                GfxClock,
                &["Raven", "Picasso", "Dali", "Lucienne"],
                &["Renoir", "Phoenix Point", "Strix Point"],
            ),
            (
                Undervolt,
                &[
                    "Renoir",
                    "Lucienne",
                    "Cezanne",
                    "Vangogh",
                    "Van Gogh",
                    "Rembrandt",
                    "Phoenix Point",
                    "Phoenix",
                    "Hawk Point",
                    "Krackan Point",
                    "Strix Point",
                    "Strix Halo",
                    "Dragon Range",
                    "Fire Range",
                ],
                &["Raven", "Picasso", "Dali", "Mendocino", "Unknown"],
            ),
            (
                SkinTemp,
                &[
                    "Renoir",
                    "Lucienne",
                    "Cezanne",
                    "Vangogh",
                    "Rembrandt",
                    "Mendocino",
                    "Phoenix Point",
                    "hawk point",
                ],
                &["Strix Point", "Strix Halo", "Krackan Point", "Picasso"],
            ),
            (
                ApuPower,
                &[
                    "Renoir",
                    "Lucienne",
                    "Cezanne",
                    "Rembrandt",
                    "Phoenix Point",
                    "Hawk Point",
                    "Krackan Point",
                    "Strix Point",
                    "StrixPoint",
                    "Strix Halo",
                ],
                &["Vangogh", "Mendocino", "Dragon Range", "Picasso"],
            ),
        ];
        for (f, yes, no) in rows {
            for fam in yes {
                assert!(supports(fam, f), "{fam} should support some feature");
            }
            for fam in no {
                assert!(!supports(fam, f), "{fam} should not support a feature");
            }
        }
        assert!(supports("Picasso", GfxClock));
        assert!(!supports("Picasso", Undervolt));
        assert!(!supports("Strix Point", SkinTemp));
        assert!(supports("hawk-point", SkinTemp));
        assert!(supports("HAWK_POINT", SkinTemp));
    }

    #[test]
    fn undervolt_encoding() {
        assert_eq!(encode_undervolt("Phoenix Point", -10), Some(0x10_0000 - 10));
        assert_eq!(encode_undervolt("Phoenix", -10), Some(0x10_0000 - 10));
        assert_eq!(encode_undervolt("Phoenix", 0), Some(0));
        assert_eq!(encode_undervolt("Strix Halo", -30), Some(0xF_FFE2));
        assert_eq!(encode_undervolt("Picasso", -10), None);
        assert_eq!(encode_undervolt("Unknown", -10), None);
        // Positive offsets and offsets below the hard floor (-50) are not sent.
        assert_eq!(encode_undervolt("Phoenix", 5), None);
        assert_eq!(encode_undervolt("Phoenix", -50), Some(0x10_0000 - 50));
        assert_eq!(encode_undervolt("Phoenix", -51), None);
        assert_eq!(encode_undervolt("Phoenix", -0x8_0001), None);
        assert_eq!(encode_undervolt("Phoenix", -0x10_0001), None);
        assert_eq!(undervolt_reset_arg(), "--set-coall=0");
    }

    #[test]
    fn extra_args_per_family() {
        let p = full_profile();
        assert_eq!(
            extra_args(&p, "Picasso", true, true),
            ["--min-gfxclk=400", "--max-gfxclk=1100"]
        );
        let args = extra_args(&p, "Phoenix Point", true, true);
        assert_eq!(
            args,
            [
                format!("--set-coall={}", 0x10_0000 - 10),
                "--apu-skin-temp=45".to_string(),
                "--apu-slow-limit=25000".to_string(),
            ]
        );
        let args = extra_args(&p, "Phoenix Point", true, false);
        assert!(!args.iter().any(|a| a.starts_with("--apu-slow-limit")));
        assert!(args.iter().any(|a| a.starts_with("--set-coall=")));
        let args = extra_args(&p, "Phoenix Point", false, true);
        assert!(!args.iter().any(|a| a.starts_with("--set-coall")));
        assert!(args.iter().any(|a| a.starts_with("--apu-skin-temp=")));
        assert_eq!(extra_args(&p, "", true, true), Vec::<String>::new());
    }

    #[test]
    fn extra_args_empty_for_old_profile() {
        let c = Config::builtin();
        for p in c.profiles.values() {
            for fam in [
                "Picasso",
                "Renoir",
                "Phoenix Point",
                "Strix Halo",
                "Unknown",
            ] {
                assert_eq!(
                    extra_args(p, fam, true, true),
                    Vec::<String>::new(),
                    "{fam}"
                );
            }
        }
    }
}
