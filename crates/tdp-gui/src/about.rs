//! The About tab: what this machine is, and who made the app.

use std::path::Path;
use tdp_core::cpu::Cpu;
use tdp_core::envelope::Envelope;
use tdp_core::sensors;

pub const SOURCE_URL: &str = "https://github.com/isaiah76/ryzen-tdp-manager";
/// The Source row's text: the URL without its scheme.
pub const SOURCE_LABEL: &str = "github.com/isaiah76/ryzen-tdp-manager";

pub const CREDITS: &[(&str, &str)] = &[
    ("Made by", "isaiah76"),
    ("Power limits", "RyzenAdj by FlyGoat"),
    ("Kernel module", "ryzen_smu by amkillam"),
    ("Interface", "iced"),
    ("License", "MIT or Apache 2.0"),
];

/// Firmware filler that names nothing.
const PLACEHOLDERS: &[&str] = &[
    "",
    "None",
    "Not Applicable",
    "Not Specified",
    "System Version",
    "System Product Name",
    "To Be Filled By O.E.M.",
    "Default string",
    "System manufacturer",
    "OEM",
    "O.E.M.",
    "Not Available",
];

fn real(v: &str) -> Option<&str> {
    let v = v.trim();
    (!PLACEHOLDERS.iter().any(|p| p.eq_ignore_ascii_case(v))).then_some(v)
}

/// A vendor as people write it: no company suffix, and all-caps words
/// longer than four letters in title case ("TOSHIBA" to "Toshiba"; "ASUS",
/// "HP" stay).
fn tidy_vendor(v: &str) -> String {
    match v {
        "ASUSTeK COMPUTER INC." => return "ASUS".into(),
        "Micro-Star International Co., Ltd." => return "MSI".into(),
        _ => {}
    }
    let mut v = v.split(',').next().unwrap_or(v).trim();
    for suffix in [" Inc.", " Co.", " Corporation", " Corp."] {
        let cut = v.len().saturating_sub(suffix.len());
        if cut > 0 && v.get(cut..).is_some_and(|t| t.eq_ignore_ascii_case(suffix)) {
            v = v[..cut].trim_end();
        }
    }
    v.split(' ')
        .map(|w| {
            let caps = w.chars().all(|c| !c.is_ascii_lowercase());
            if caps && w.len() > 4 && w.is_ascii() {
                w[..1].to_owned() + &w[1..].to_ascii_lowercase()
            } else {
                w.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// "Vendor model" from the DMI fields.
// shortcut: vendor/model rules cover common laptop makers, extend tidy_vendor when users report odd names
pub fn device_name(vendor: &str, product_name: &str, product_version: &str) -> Option<String> {
    let raw_vendor = real(vendor);
    let vendor = raw_vendor.map(tidy_vendor);
    // Lenovo keeps the marketing name in product_version, a code in product_name.
    let model = match (raw_vendor, real(product_version)) {
        (Some("LENOVO"), Some(v)) => Some(v),
        _ => real(product_name),
    };
    match (vendor, model) {
        // The model repeats the vendor, maybe in other case: keep ours.
        (Some(v), Some(m)) if m.get(..v.len()).is_some_and(|p| p.eq_ignore_ascii_case(&v)) => {
            Some(format!("{v}{}", &m[v.len()..]))
        }
        (Some(v), Some(m)) => Some(format!("{v} {m}")),
        (Some(v), None) => Some(v),
        (None, Some(m)) => Some(m.to_string()),
        (None, None) => None,
    }
}

/// The processor and its built-in graphics, split at " w/ ".
pub fn split_model(model: &str) -> (String, Option<String>) {
    match model.split_once(" w/ ") {
        Some((cpu, gfx)) => (
            cpu.trim().to_string(),
            Some(gfx.trim().trim_end_matches(" Gfx").to_string()),
        ),
        None => (model.trim().to_string(), None),
    }
}

/// Physical cores and threads from the first processor in `/proc/cpuinfo`.
pub fn cores(cpuinfo: &str) -> Option<(u32, u32)> {
    let first = cpuinfo.split("\n\n").next()?;
    let field = |key: &str| {
        first.lines().find_map(|l| {
            let (k, v) = l.split_once(':')?;
            (k.trim() == key).then(|| v.trim().parse().ok())?
        })
    };
    Some((field("cpu cores")?, field("siblings")?))
}

/// How ryzenadj reaches the chip's power controller.
pub fn smu_access(ryzen_smu_loaded: bool, cmdline: &str) -> &'static str {
    if ryzen_smu_loaded {
        "Kernel module"
    } else if cmdline.split_whitespace().any(|a| a == "iomem=relaxed") {
        "Memory access"
    } else {
        "None"
    }
}

/// What the About card shows, before formatting.
pub struct Facts {
    pub device: Option<String>,
    pub model: String,
    pub cores: Option<(u32, u32)>,
    pub max_clock_ghz: Option<f32>,
    pub power_range: Option<(u32, u32)>,
    pub smu: &'static str,
    pub kernel: Option<String>,
}

/// Label and value rows, skipping what is unknown.
pub fn rows(f: &Facts) -> Vec<(&'static str, String)> {
    let (cpu, gfx) = split_model(&f.model);
    let mut r = Vec::new();
    let mut push = |label, value: Option<String>| {
        if let Some(v) = value {
            r.push((label, v));
        }
    };
    push("Device", f.device.clone());
    push("Processor", (!cpu.is_empty()).then_some(cpu));
    push("Graphics", gfx);
    push(
        "Cores",
        f.cores.map(|(c, t)| format!("{c} cores, {t} threads")),
    );
    push(
        "Clock",
        f.max_clock_ghz.map(|g| format!("up to {g:.1} GHz")),
    );
    push(
        "Power range",
        f.power_range.map(|(lo, hi)| format!("{lo}–{hi} W")),
    );
    push("SMU access", Some(f.smu.to_string()));
    push("Kernel", f.kernel.clone());
    push("Version", Some(env!("CARGO_PKG_VERSION").to_string()));
    r
}

/// Reads this machine's details. `env` is the envelope in use, if any.
pub fn load(cpu: Option<&Cpu>, env: Option<&Envelope>) -> Vec<(&'static str, String)> {
    let read = |p: &str| std::fs::read_to_string(p).unwrap_or_default();
    let dmi = |f: &str| read(&format!("/sys/class/dmi/id/{f}"));
    rows(&Facts {
        device: device_name(
            &dmi("sys_vendor"),
            &dmi("product_name"),
            &dmi("product_version"),
        ),
        model: cpu.map(|c| c.model.clone()).unwrap_or_default(),
        cores: cores(&read("/proc/cpuinfo")),
        max_clock_ghz: sensors::max_clock_ghz(Path::new(sensors::CPU_ROOT)),
        power_range: env.map(|e| (e.stapm_min_w, e.stapm_max_w)),
        smu: smu_access(
            Path::new("/sys/kernel/ryzen_smu_drv").exists(),
            &read("/proc/cmdline"),
        ),
        kernel: real(&read("/proc/sys/kernel/osrelease")).map(String::from),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_name_lenovo() {
        assert_eq!(
            device_name("LENOVO", "20NMS13801", "ThinkPad X395").as_deref(),
            Some("Lenovo ThinkPad X395")
        );
    }

    #[test]
    fn device_name_skips_placeholders() {
        assert_eq!(
            device_name(
                "System manufacturer",
                "System Product Name",
                "System Version"
            ),
            None
        );
        assert_eq!(
            device_name("To be filled by O.E.M.", "to be filled by o.e.m.", ""),
            None
        );
        assert_eq!(
            device_name("To Be Filled By O.E.M.", "To Be Filled By O.E.M.", ""),
            None
        );
        assert_eq!(
            device_name("Dell Inc.", "XPS 13 9310", "").as_deref(),
            Some("Dell XPS 13 9310")
        );
        assert_eq!(
            device_name("ASUSTeK COMPUTER INC.", "ASUS TUF Gaming A15", "1.0").as_deref(),
            Some("ASUS TUF Gaming A15")
        );
        assert_eq!(
            device_name("Framework", "System Product Name", "").as_deref(),
            Some("Framework")
        );
    }

    #[test]
    fn device_name_title_cases_vendor() {
        let cases = [
            ("TOSHIBA", "Satellite C55", "Toshiba Satellite C55"),
            ("HUAWEI", "MateBook D 16", "Huawei MateBook D 16"),
            (
                "SAMSUNG ELECTRONICS CO., LTD.",
                "Galaxy Book3",
                "Samsung Electronics Galaxy Book3",
            ),
            ("HP", "HP ProBook 445 G8", "HP ProBook 445 G8"),
            ("TOSHIBA", "TOSHIBA dynabook", "Toshiba dynabook"),
            ("Acer", "Swift 3", "Acer Swift 3"),
            ("Médion AG", "Akoya", "Médion AG Akoya"),
        ];
        for (vendor, product, want) in cases {
            assert_eq!(
                device_name(vendor, product, "").as_deref(),
                Some(want),
                "{vendor}"
            );
        }
    }

    #[test]
    fn split_model_cases() {
        assert_eq!(
            split_model("AMD Ryzen 5 PRO 3500U w/ Radeon Vega Mobile Gfx"),
            (
                "AMD Ryzen 5 PRO 3500U".to_string(),
                Some("Radeon Vega Mobile".to_string())
            )
        );
        assert_eq!(
            split_model("AMD Ryzen 7 5800H"),
            ("AMD Ryzen 7 5800H".to_string(), None)
        );
    }

    #[test]
    fn cores_from_cpuinfo() {
        let info = "processor\t: 0\nsiblings\t: 8\ncpu cores\t: 4\n\nprocessor\t: 1\n";
        assert_eq!(cores(info), Some((4, 8)));
        assert_eq!(cores("processor\t: 0\n"), None);
    }

    #[test]
    fn smu_access_cases() {
        assert_eq!(smu_access(true, ""), "Kernel module");
        assert_eq!(smu_access(false, "quiet iomem=relaxed"), "Memory access");
        assert_eq!(smu_access(false, "quiet"), "None");
    }

    #[test]
    fn about_hides_missing_rows() {
        let r = rows(&Facts {
            device: None,
            model: "AMD Ryzen 7 5800H".into(),
            cores: Some((8, 16)),
            max_clock_ghz: None,
            power_range: Some((6, 45)),
            smu: "None",
            kernel: Some("6.12.1".into()),
        });
        let labels: Vec<&str> = r.iter().map(|(l, _)| *l).collect();
        for gone in ["Device", "Graphics", "Clock"] {
            assert!(!labels.contains(&gone), "{gone} shown: {labels:?}");
        }
        assert!(labels.contains(&"Version"));
        let value = |l| r.iter().find(|(k, _)| *k == l).unwrap().1.clone();
        assert_eq!(value("Cores"), "8 cores, 16 threads");
        assert_eq!(value("Power range"), "6–45 W");
    }

    #[test]
    fn clock_row_format() {
        let r = rows(&Facts {
            device: Some("Lenovo ThinkPad X395".into()),
            model: "AMD Ryzen 5 PRO 3500U w/ Radeon Vega Mobile Gfx".into(),
            cores: None,
            max_clock_ghz: Some(3.7),
            power_range: None,
            smu: "Kernel module",
            kernel: None,
        });
        let labels: Vec<&str> = r.iter().map(|(l, _)| *l).collect();
        assert_eq!(
            labels,
            [
                "Device",
                "Processor",
                "Graphics",
                "Clock",
                "SMU access",
                "Version"
            ]
        );
        assert_eq!(r[3].1, "up to 3.7 GHz");
    }

    #[test]
    fn ui_copy_has_no_technical_terms_or_symbols() {
        let full = include_str!("about.rs");
        let src = &full[..full.find("#[cfg(test)]").unwrap()];
        let literals: Vec<&str> = src.split('"').skip(1).step_by(2).collect();
        for lit in literals {
            let l = lit.to_lowercase();
            for banned in [
                "stapm", "ppt", "tctl", "package", "built-in", "●", "✓", "🔒",
            ] {
                assert!(!l.contains(banned), "UI text {lit:?} contains {banned:?}");
            }
        }
    }
}
