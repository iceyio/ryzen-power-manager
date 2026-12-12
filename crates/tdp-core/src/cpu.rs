//! CPU detection from `/proc/cpuinfo`.

use serde::{Deserialize, Serialize};
use std::fmt;

/// Power class of a CPU, derived from its model name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CpuClass {
    /// U / C suffix and most "Ryzen AI" chips: 15 W class.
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
    let Some(number) = tokens
        .iter()
        .find(|t| t.len() >= 4 && t.starts_with(|c: char| c.is_ascii_digit()))
    else {
        return CpuClass::Unknown;
    };
    match number.trim_start_matches(|c: char| c.is_ascii_digit()) {
        "U" | "C" => CpuClass::U,
        "H" | "HS" => CpuClass::H,
        "HX" | "HX3D" => CpuClass::Hx,
        "" | "X" | "XT" | "X3D" | "G" | "GE" | "GT" | "F" | "E" => CpuClass::Desktop,
        _ => CpuClass::Unknown,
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
            ("AMD Ryzen Z1 Extreme", CpuClass::Unknown),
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
}
