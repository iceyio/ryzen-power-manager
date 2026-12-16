//! CPU detection from `/proc/cpuinfo`.

use serde::{Deserialize, Serialize};
use std::fmt;

/// Power class of a CPU, derived from its model name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CpuClass {
    /// U / C suffix, most "Ryzen AI" chips, Z-series handhelds and the
    /// suffix-less Ryzen 200 series: 15 W class.
    U,
    /// H / HS suffix and "Ryzen AI Max": 35 W class.
    H,
    /// HX suffix: 45 W+ class.
    Hx,
    Desktop,
    Unknown,
}

impl fmt::Display for CpuClass {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::U => "U (15 W class)",
            Self::H => "H/HS (35 W class)",
            Self::Hx => "HX (45 W+ class)",
            Self::Desktop => "desktop (unsupported)",
            Self::Unknown => "unknown (unsupported)",
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cpu {
    pub model: String,
    pub class: CpuClass,
}

/// Returns the first `model name` value in cpuinfo text.
pub fn model_name(cpuinfo: &str) -> Option<&str> {
    cpuinfo.lines().find_map(|line| {
        let (key, value) = line.split_once(':')?;
        (key.trim() == "model name").then(|| value.trim())
    })
}

/// Classifies a CPU by its model name, e.g. "AMD Ryzen 5 PRO 3500U w/ Radeon Vega Mobile Gfx".
pub fn classify(model: &str) -> CpuClass {
    let upper = model.to_ascii_uppercase();
    // Tokens between "RYZEN" and the graphics / core-count tail.
    let tokens: Vec<&str> = upper
        .split_whitespace()
        .skip_while(|t| *t != "RYZEN")
        .skip(1)
        .take_while(|t| *t != "W/" && *t != "WITH" && !t.contains("-CORE"))
        .collect();
    if tokens.is_empty() {
        return CpuClass::Unknown;
    }
    if tokens.contains(&"THREADRIPPER") {
        return CpuClass::Desktop;
    }
    // Newer naming: "Ryzen AI 9 HX 370", "Ryzen AI 7 350", "Ryzen AI Max+ 395".
    if tokens.contains(&"AI") {
        return if tokens.iter().any(|t| t.starts_with("MAX")) {
            CpuClass::H
        } else if tokens.contains(&"HX") {
            CpuClass::Hx
        } else {
            CpuClass::U
        };
    }
    // Handhelds: "Ryzen Z1 Extreme", "Ryzen Z2 Go" (configurable 6-35 W).
    if tokens[0].starts_with('Z') && tokens[0][1..].starts_with(|c: char| c.is_ascii_digit()) {
        return CpuClass::U;
    }
    let Some(number) = tokens
        .iter()
        .find(|t| t.len() >= 4 && t.starts_with(|c: char| c.is_ascii_digit()))
    else {
        // Ryzen 200 series ("Ryzen 7 260") has no suffix. Some are 35-54 W
        // parts, but the U envelope is the safe choice for all of them.
        let ryzen_200 = tokens
            .iter()
            .any(|t| t.len() == 3 && t.bytes().all(|b| b.is_ascii_digit()));
        return if ryzen_200 {
            CpuClass::U
        } else {
            CpuClass::Unknown
        };
    };
    match number.trim_start_matches(|c: char| c.is_ascii_digit()) {
        "U" | "C" => CpuClass::U,
        "H" | "HS" => CpuClass::H,
        "HX" | "HX3D" => CpuClass::Hx,
        "" | "X" | "XT" | "X3D" | "G" | "GE" | "GT" | "F" | "E" => CpuClass::Desktop,
        _ => CpuClass::Unknown,
    }
}

/// Splits a CPU model string into processor and integrated graphics parts,
/// handling both `" w/ "` and `" with "` case-insensitively.
pub fn split_model(model: &str) -> (&str, Option<&str>) {
    let lower = model.to_ascii_lowercase();
    let found = [" w/ ", " with "]
        .into_iter()
        .filter_map(|pat| lower.find(pat).map(|idx| (idx, pat.len())))
        .min_by_key(|&(idx, _)| idx);
    match found {
        Some((idx, len)) => (model[..idx].trim(), Some(model[idx + len..].trim())),
        None => (model.trim(), None),
    }
}

/// Reads `/proc/cpuinfo` and classifies the CPU.
pub fn detect() -> std::io::Result<Cpu> {
    let text = std::fs::read_to_string("/proc/cpuinfo")?;
    let model = model_name(&text).unwrap_or("unknown").to_string();
    Ok(Cpu {
        class: classify(&model),
        model,
    })
}

/// Counts AMD (`0x1002`) GPUs under `root/sys/class/drm/card<N>`; connector
/// entries like `card1-eDP-1` and `renderD*` nodes don't count.
pub fn amd_gpu_count(root: &std::path::Path) -> usize {
    let Ok(dir) = std::fs::read_dir(root.join("sys/class/drm")) else {
        return 0;
    };
    dir.flatten()
        .filter(|e| {
            let name = e.file_name();
            let n = name.to_string_lossy();
            n.strip_prefix("card")
                .is_some_and(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()))
        })
        .filter(|e| {
            std::fs::read_to_string(e.path().join("device/vendor"))
                .is_ok_and(|v| v.trim() == "0x1002")
        })
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_model_name() {
        let text = "processor\t: 0\nvendor_id\t: AuthenticAMD\nmodel name\t: AMD Ryzen 5 PRO 3500U w/ Radeon Vega Mobile Gfx\nflags\t\t: fpu\n";
        assert_eq!(
            model_name(text),
            Some("AMD Ryzen 5 PRO 3500U w/ Radeon Vega Mobile Gfx")
        );
        assert_eq!(model_name("processor : 0\n"), None);
    }

    #[test]
    fn classifies_real_model_strings() {
        let cases = [
            (
                "AMD Ryzen 5 PRO 3500U w/ Radeon Vega Mobile Gfx",
                CpuClass::U,
            ),
            ("AMD Ryzen 5 3500U with Radeon Vega Mobile Gfx", CpuClass::U),
            ("AMD Ryzen 7 5825C with Radeon Graphics", CpuClass::U),
            ("AMD Ryzen 7 7840U w/ Radeon  780M Graphics", CpuClass::U),
            ("AMD Ryzen 7 4800H with Radeon Graphics", CpuClass::H),
            ("AMD Ryzen 9 5900HS with Radeon Graphics", CpuClass::H),
            (
                "AMD Ryzen 7 PRO 7840HS w/ Radeon 780M Graphics",
                CpuClass::H,
            ),
            ("AMD Ryzen 9 7945HX with Radeon Graphics", CpuClass::Hx),
            ("AMD Ryzen 9 7945HX3D with Radeon Graphics", CpuClass::Hx),
            ("AMD Ryzen AI 9 HX 370 w/ Radeon 890M", CpuClass::Hx),
            ("AMD Ryzen AI 7 350 w/ Radeon 860M", CpuClass::U),
            ("AMD RYZEN AI MAX+ 395 w/ Radeon 8060S", CpuClass::H),
            ("AMD Ryzen 7 5800X 8-Core Processor", CpuClass::Desktop),
            ("AMD Ryzen 5 5600G with Radeon Graphics", CpuClass::Desktop),
            ("AMD Ryzen 5 3600 6-Core Processor", CpuClass::Desktop),
            ("AMD Ryzen 9 7950X3D 16-Core Processor", CpuClass::Desktop),
            (
                "AMD Ryzen Threadripper 3970X 32-Core Processor",
                CpuClass::Desktop,
            ),
            ("AMD Ryzen Z1 Extreme", CpuClass::U),
            ("AMD Ryzen Z1", CpuClass::U),
            ("AMD Ryzen Z2 Go", CpuClass::U),
            ("AMD Ryzen AI Z2 Extreme", CpuClass::U),
            ("AMD Ryzen 7 260 w/ Radeon 780M Graphics", CpuClass::U),
            ("AMD Ryzen 5 220 w/ Radeon 740M Graphics", CpuClass::U),
            ("AMD Ryzen 7 8840U w/ Radeon 780M Graphics", CpuClass::U),
            ("AMD Ryzen 7 7735HS with Radeon Graphics", CpuClass::H),
            ("AMD Ryzen 3 7320U with Radeon Graphics", CpuClass::U),
            ("AMD Ryzen 7 2700U with Radeon Vega Mobile Gfx", CpuClass::U),
            ("AMD Ryzen Zen", CpuClass::Unknown),
            (
                "Intel(R) Core(TM) i7-8550U CPU @ 1.80GHz",
                CpuClass::Unknown,
            ),
            ("", CpuClass::Unknown),
        ];
        for (model, want) in cases {
            assert_eq!(classify(model), want, "{model}");
        }
    }

    #[test]
    fn splits_model_and_graphics() {
        assert_eq!(
            split_model("AMD Ryzen 5 PRO 3500U w/ Radeon Vega Mobile Gfx"),
            ("AMD Ryzen 5 PRO 3500U", Some("Radeon Vega Mobile Gfx"))
        );
        assert_eq!(
            split_model("AMD Ryzen 7 4800H with Radeon Graphics"),
            ("AMD Ryzen 7 4800H", Some("Radeon Graphics"))
        );
        assert_eq!(
            split_model("AMD Ryzen 7 5800H WITH Radeon Graphics"),
            ("AMD Ryzen 7 5800H", Some("Radeon Graphics"))
        );
        assert_eq!(
            split_model("AMD Ryzen 7 5800H"),
            ("AMD Ryzen 7 5800H", None)
        );
    }

    #[test]
    fn counts_amd_gpus() {
        let root = std::env::temp_dir().join(format!("tdp-core-gpu-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let drm = root.join("sys/class/drm");
        for (name, vendor) in [
            ("card0", Some("0x1002\n")),
            ("card1", Some("0x1002\n")),
            ("card2", Some("0x8086\n")),
            ("card1-eDP-1", Some("0x1002\n")),
            ("renderD128", Some("0x1002\n")),
            ("card", Some("0x1002\n")),
            ("card3", None),
        ] {
            let dev = drm.join(name).join("device");
            std::fs::create_dir_all(&dev).unwrap();
            if let Some(v) = vendor {
                std::fs::write(dev.join("vendor"), v).unwrap();
            }
        }
        assert_eq!(amd_gpu_count(&root), 2);
        assert_eq!(amd_gpu_count(&root.join("nope")), 0);
        std::fs::remove_dir_all(&root).unwrap();
    }
}
