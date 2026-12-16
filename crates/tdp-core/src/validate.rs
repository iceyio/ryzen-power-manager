//! Pure config validation. Every error names its profile (or section), field
//! and allowed range.

use crate::config::{Config, Profile};
use crate::cpu::CpuClass;
use crate::envelope::{
    Envelope, MIN_CURRENT_A, MIN_SOC_CURRENT_A, TEMP_HARD_MAX_C, UNDERVOLT_HARD_MIN,
};
use std::fmt;

pub const MIN_REAPPLY_INTERVAL_SECS: u64 = 30;
const MAX_PROFILE_NAME_LEN: usize = 32;
/// Graphics clock bounds (MHz) for `gfx_min_mhz` / `gfx_max_mhz`.
pub const GFX_CLOCK_MHZ: (u32, u32) = (200, 3000);
/// CPU clock bounds (MHz) for `max_clock_mhz`; tdpd clamps to the chip's range.
pub const CPU_CLOCK_MHZ: (u32, u32) = (400, 6000);
/// Lowest surface temperature limit (°C).
pub const SKIN_TEMP_MIN_C: u32 = 35;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidationError {
    /// e.g. "profile 'turbo'" or "[daemon]".
    pub scope: String,
    pub field: &'static str,
    pub message: String,
}

impl fmt::Display for ValidationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}: {}", self.scope, self.field, self.message)
    }
}

impl std::error::Error for ValidationError {}

/// All errors from one validation run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidationErrors(pub Vec<ValidationError>);

impl fmt::Display for ValidationErrors {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, e) in self.0.iter().enumerate() {
            if i > 0 {
                writeln!(f)?;
            }
            write!(f, "{e}")?;
        }
        Ok(())
    }
}

impl std::error::Error for ValidationErrors {}

struct Errors(Vec<ValidationError>);

impl Errors {
    fn push(&mut self, scope: &str, field: &'static str, message: String) {
        self.0.push(ValidationError {
            scope: scope.to_string(),
            field,
            message,
        });
    }

    fn range(
        &mut self,
        scope: &str,
        field: &'static str,
        value: u32,
        lo: u32,
        hi: u32,
        unit: &str,
    ) {
        if !(lo..=hi).contains(&value) {
            self.push(
                scope,
                field,
                format!("{value} {unit} is outside the allowed range {lo}–{hi} {unit}"),
            );
        }
    }
}

/// The class envelope with `[envelope]` overrides applied. Refuses desktop and
/// unknown CPUs unless `[advanced] force = true`; forced CPUs get the U-class
/// envelope as the most conservative base.
pub fn effective_envelope(cfg: &Config, class: CpuClass) -> Result<Envelope, ValidationErrors> {
    let base = match Envelope::for_class(class) {
        Some(e) => e,
        None if cfg.advanced.force => Envelope::for_class(CpuClass::U).expect("U has an envelope"),
        None => {
            return Err(ValidationErrors(vec![ValidationError {
                scope: "cpu".into(),
                field: "class",
                message: format!(
                    "{class} CPUs are not supported; set force = true under [advanced] to override"
                ),
            }]));
        }
    };
    Ok(base.with_overrides(&cfg.envelope))
}

/// Validates the CPU class, envelope and whole config. Returns the envelope used.
pub fn validate_for_cpu(cfg: &Config, class: CpuClass) -> Result<Envelope, ValidationErrors> {
    let env = effective_envelope(cfg, class)?;
    validate(cfg, &env).map(|()| env)
}

/// Validates the config against an envelope.
pub fn validate(cfg: &Config, env: &Envelope) -> Result<(), ValidationErrors> {
    let mut e = Errors(Vec::new());
    check_envelope(&mut e, env);

    let d = &cfg.daemon;
    if d.reapply_interval_secs < MIN_REAPPLY_INTERVAL_SECS {
        e.push(
            "[daemon]",
            "reapply_interval_secs",
            format!(
                "{} s is below the minimum of {MIN_REAPPLY_INTERVAL_SECS} s",
                d.reapply_interval_secs
            ),
        );
    }
    for (field, name) in [
        ("ac_profile", &d.ac_profile),
        ("battery_profile", &d.battery_profile),
    ] {
        if !cfg.profiles.contains_key(name) {
            e.push(
                "[daemon]",
                field,
                format!("profile '{name}' is not defined"),
            );
        }
    }
    match (d.low_battery_percent, &d.low_battery_profile) {
        (None, None) => {}
        (Some(pct), Some(name)) => {
            let max = 100 - crate::mode::LOW_BATTERY_HYSTERESIS;
            if !(1..=max).contains(&pct) {
                e.push(
                    "[daemon]",
                    "low_battery_percent",
                    format!("{pct} is outside 1..={max}"),
                );
            }
            if !cfg.profiles.contains_key(name) {
                e.push(
                    "[daemon]",
                    "low_battery_profile",
                    format!("profile '{name}' is not defined"),
                );
            }
        }
        (Some(_), None) | (None, Some(_)) => e.push(
            "[daemon]",
            "low_battery_percent",
            "set both low_battery_percent and low_battery_profile, or neither".into(),
        ),
    }
    if cfg.profiles.is_empty() {
        e.push(
            "[profiles]",
            "profiles",
            "at least one profile is required".into(),
        );
    }
    for (name, p) in &cfg.profiles {
        check_profile(&mut e, name, p, env, cfg.advanced.allow_soc_limits);
        check_extras(&mut e, name, p, env, cfg.advanced.allow_undervolt);
    }

    if e.0.is_empty() {
        Ok(())
    } else {
        Err(ValidationErrors(e.0))
    }
}

fn check_envelope(e: &mut Errors, env: &Envelope) {
    let s = "[envelope]";
    if env.stapm_min_w == 0 || env.stapm_min_w > env.stapm_max_w {
        e.push(
            s,
            "stapm_min_w",
            format!("must be between 1 and stapm_max_w ({})", env.stapm_max_w),
        );
    }
    if env.fast_max_w < env.stapm_max_w {
        e.push(
            s,
            "fast_max_w",
            format!("must be at least stapm_max_w ({})", env.stapm_max_w),
        );
    }
    if env.temp_min_c > env.temp_max_c {
        e.push(
            s,
            "temp_min_c",
            format!("must not exceed temp_max_c ({})", env.temp_max_c),
        );
    }
    if env.temp_max_c > TEMP_HARD_MAX_C {
        e.push(
            s,
            "temp_max_c",
            format!("must not exceed {TEMP_HARD_MAX_C} °C"),
        );
    }
    if env.current_max_a < MIN_CURRENT_A {
        e.push(
            s,
            "current_max_a",
            format!("must be at least {MIN_CURRENT_A} A"),
        );
    }
    if env.soc_current_max_a < MIN_SOC_CURRENT_A {
        e.push(
            s,
            "soc_current_max_a",
            format!("must be at least {MIN_SOC_CURRENT_A} A"),
        );
    }
    if !(UNDERVOLT_HARD_MIN..=0).contains(&env.undervolt_min) {
        e.push(
            s,
            "undervolt_min",
            format!("must be between {UNDERVOLT_HARD_MIN} and 0"),
        );
    }
}

/// Profile names: 1–32 characters from a-z, 0-9, '-' and '_'.
pub fn is_valid_profile_name(name: &str) -> bool {
    is_valid_word(name)
}

/// 1–32 characters from a-z, 0-9, '-' and '_' (profile names and sysfs values).
fn is_valid_word(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_PROFILE_NAME_LEN
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
}

fn check_profile(e: &mut Errors, name: &str, p: &Profile, env: &Envelope, allow_soc: bool) {
    let s = format!("profile '{name}'");
    if !is_valid_profile_name(name) {
        e.push(
            &s,
            "name",
            format!("use 1–{MAX_PROFILE_NAME_LEN} characters from a-z, 0-9, '-' and '_'"),
        );
    }

    e.range(
        &s,
        "stapm_w",
        p.stapm_w,
        env.stapm_min_w,
        env.stapm_max_w,
        "W",
    );
    if p.fast_w < p.stapm_w || p.fast_w > env.fast_max_w {
        e.push(
            &s,
            "fast_w",
            format!(
                "{} W must be between stapm_w ({} W) and the envelope maximum ({} W)",
                p.fast_w, p.stapm_w, env.fast_max_w
            ),
        );
    }
    if p.slow_w < p.stapm_w || p.slow_w > p.fast_w {
        e.push(
            &s,
            "slow_w",
            format!(
                "{} W must be between stapm_w ({} W) and fast_w ({} W)",
                p.slow_w, p.stapm_w, p.fast_w
            ),
        );
    }
    e.range(&s, "temp_c", p.temp_c, env.temp_min_c, env.temp_max_c, "°C");

    check_current_pair(
        e,
        &s,
        ("vrm_current_a", p.vrm_current_a),
        ("vrm_max_current_a", p.vrm_max_current_a),
        MIN_CURRENT_A,
        env.current_max_a,
    );
    // SoC limits are ignored (never sent) unless explicitly allowed.
    if allow_soc {
        check_current_pair(
            e,
            &s,
            ("soc_current_a", p.soc_current_a),
            ("soc_max_current_a", p.soc_max_current_a),
            MIN_SOC_CURRENT_A,
            env.soc_current_max_a,
        );
    }
}

/// The CPU, graphics and undervolt fields. Whether the machine offers a
/// value is checked when applying, not here.
fn check_extras(e: &mut Errors, name: &str, p: &Profile, env: &Envelope, allow_undervolt: bool) {
    let s = format!("profile '{name}'");
    for (field, v) in [
        ("power_mode", &p.power_mode),
        ("energy_pref", &p.energy_pref),
        ("governor", &p.governor),
    ] {
        if let Some(v) = v {
            if !is_valid_word(v) {
                e.push(
                    &s,
                    field,
                    format!("'{v}' must be 1–{MAX_PROFILE_NAME_LEN} characters from a-z, 0-9, '-' and '_'"),
                );
            }
        }
    }
    if let Some(v) = p.max_clock_mhz {
        e.range(
            &s,
            "max_clock_mhz",
            v,
            CPU_CLOCK_MHZ.0,
            CPU_CLOCK_MHZ.1,
            "MHz",
        );
    }
    // Undervolt is ignored (never sent) unless explicitly allowed.
    if let (true, Some(v)) = (allow_undervolt, p.undervolt) {
        if !(env.undervolt_min..=0).contains(&v) {
            e.push(
                &s,
                "undervolt",
                format!("{v} is outside the allowed range {}–0", env.undervolt_min),
            );
        }
    }
    let (lo, hi) = GFX_CLOCK_MHZ;
    if let Some(v) = p.gfx_min_mhz {
        e.range(&s, "gfx_min_mhz", v, lo, hi, "MHz");
    }
    if let Some(v) = p.gfx_max_mhz {
        e.range(&s, "gfx_max_mhz", v, lo, hi, "MHz");
    }
    if let (Some(min), Some(max)) = (p.gfx_min_mhz, p.gfx_max_mhz) {
        if min > max {
            e.push(
                &s,
                "gfx_min_mhz",
                format!("{min} MHz must not exceed gfx_max_mhz ({max} MHz)"),
            );
        }
    }
    if let Some(v) = p.skin_temp_c {
        e.range(&s, "skin_temp_c", v, SKIN_TEMP_MIN_C, env.temp_max_c, "°C");
    }
    if let Some(v) = p.apu_power_w {
        e.range(&s, "apu_power_w", v, env.stapm_min_w, env.fast_max_w, "W");
    }
}

fn check_current_pair(
    e: &mut Errors,
    s: &str,
    (tdc_field, tdc): (&'static str, Option<u32>),
    (edc_field, edc): (&'static str, Option<u32>),
    lo: u32,
    hi: u32,
) {
    if let Some(v) = tdc {
        e.range(s, tdc_field, v, lo, hi, "A");
    }
    if let Some(v) = edc {
        e.range(s, edc_field, v, lo, hi, "A");
    }
    if let (Some(t), Some(m)) = (tdc, edc) {
        if t > m {
            e.push(
                s,
                tdc_field,
                format!("{t} A must not exceed {edc_field} ({m} A)"),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_name_rule() {
        assert!(is_valid_profile_name("custom-1"));
        let long = "x".repeat(33);
        for bad in ["", "My", "a b", long.as_str(), "é"] {
            assert!(!is_valid_profile_name(bad), "{bad}");
        }
    }

    fn u_env() -> Envelope {
        Envelope::for_class(CpuClass::U).unwrap()
    }

    fn errors(cfg: &Config) -> Vec<ValidationError> {
        validate(cfg, &u_env())
            .err()
            .map(|e| e.0)
            .unwrap_or_default()
    }

    fn with_turbo(f: impl FnOnce(&mut Profile)) -> Config {
        let mut c = Config::builtin();
        f(c.profiles.get_mut("turbo").unwrap());
        c
    }

    #[test]
    fn builtin_config_is_valid_for_every_mobile_class() {
        for class in [CpuClass::U, CpuClass::H, CpuClass::Hx] {
            validate_for_cpu(&Config::builtin(), class).unwrap();
        }
    }

    #[test]
    fn refuses_desktop_and_unknown_without_force() {
        let mut c = Config::builtin();
        for class in [CpuClass::Desktop, CpuClass::Unknown] {
            let err = validate_for_cpu(&c, class).unwrap_err().to_string();
            assert!(err.contains("force = true"), "{err}");
        }
        c.advanced.force = true;
        let env = validate_for_cpu(&c, CpuClass::Desktop).unwrap();
        assert_eq!(env, u_env());
    }

    #[test]
    fn error_names_profile_field_and_range() {
        let errs = errors(&with_turbo(|p| p.stapm_w = 40));
        let msgs: Vec<String> = errs.iter().map(ToString::to_string).collect();
        assert!(
            msgs.contains(
                &"profile 'turbo': stapm_w: 40 W is outside the allowed range 6–25 W".to_string()
            ),
            "{msgs:?}"
        );
    }

    #[test]
    fn enforces_stapm_le_slow_le_fast() {
        let errs = errors(&with_turbo(|p| p.slow_w = 31));
        assert!(errs.iter().any(|e| e.field == "slow_w"));
        let errs = errors(&with_turbo(|p| p.slow_w = 20));
        assert!(errs.iter().any(|e| e.field == "slow_w"));
        let errs = errors(&with_turbo(|p| p.fast_w = 20));
        assert!(errs.iter().any(|e| e.field == "fast_w"));
        let errs = errors(&with_turbo(|p| p.fast_w = 31));
        assert!(errs.iter().any(|e| e.field == "fast_w"));
    }

    #[test]
    fn checks_temperature_and_currents() {
        assert!(
            errors(&with_turbo(|p| p.temp_c = 99))
                .iter()
                .any(|e| e.field == "temp_c")
        );
        assert!(
            errors(&with_turbo(|p| p.vrm_current_a = Some(90)))
                .iter()
                .any(|e| e.field == "vrm_current_a")
        );
        let errs = errors(&with_turbo(|p| {
            p.vrm_current_a = Some(60);
            p.vrm_max_current_a = Some(50);
        }));
        assert!(errs.iter().any(|e| e.field == "vrm_current_a"), "{errs:?}");
        assert_eq!(
            errors(&with_turbo(|p| {
                p.vrm_current_a = Some(50);
                p.vrm_max_current_a = Some(60);
            })),
            []
        );
    }

    #[test]
    fn soc_limits_checked_only_when_allowed() {
        let mut c = with_turbo(|p| p.soc_current_a = Some(500));
        assert!(errors(&c).is_empty(), "ignored while disabled");
        c.advanced.allow_soc_limits = true;
        assert!(errors(&c).iter().any(|e| e.field == "soc_current_a"));
    }

    #[test]
    fn checks_daemon_section() {
        let mut c = Config::builtin();
        c.daemon.reapply_interval_secs = 5;
        c.daemon.battery_profile = "nope".into();
        let errs = errors(&c);
        assert!(errs.iter().any(|e| e.field == "reapply_interval_secs"));
        assert!(
            errs.iter()
                .any(|e| e.field == "battery_profile" && e.message.contains("nope"))
        );
    }

    #[test]
    fn checks_low_battery_settings() {
        let mut c = Config::builtin();
        assert_eq!(errors(&c), [], "shipped config");

        for (pct, profile, field) in [
            (Some(0), Some("silent"), "low_battery_percent"),
            (Some(96), Some("silent"), "low_battery_percent"),
            (Some(20), Some("nope"), "low_battery_profile"),
            (Some(20), None, "low_battery_percent"),
            (None, Some("silent"), "low_battery_percent"),
        ] {
            c.daemon.low_battery_percent = pct;
            c.daemon.low_battery_profile = profile.map(Into::into);
            let errs = errors(&c);
            assert!(
                errs.iter().any(|e| e.field == field),
                "{pct:?} {profile:?}: {errs:?}"
            );
        }
    }

    #[test]
    fn rejects_bad_profile_names() {
        let mut c = Config::builtin();
        let p = c.profiles["turbo"].clone();
        c.profiles.insert("Bad Name".into(), p);
        assert!(errors(&c).iter().any(|e| e.field == "name"));
    }

    fn has(cfg: &Config, field: &str) -> bool {
        errors(cfg).iter().any(|e| e.field == field)
    }

    #[test]
    fn checks_undervolt_only_when_allowed() {
        let mut c = with_turbo(|p| p.undervolt = Some(-40));
        assert!(errors(&c).is_empty(), "ignored while disabled");
        c.advanced.allow_undervolt = true;
        let errs = errors(&c);
        assert!(
            errs.iter()
                .any(|e| e.field == "undervolt" && e.message.contains("-30")),
            "{errs:?}"
        );
        c.profiles.get_mut("turbo").unwrap().undervolt = Some(1);
        assert!(has(&c, "undervolt"));
        c.profiles.get_mut("turbo").unwrap().undervolt = Some(-30);
        assert_eq!(errors(&c), []);
    }

    #[test]
    fn checks_new_ranges() {
        assert!(has(
            &with_turbo(|p| p.gfx_min_mhz = Some(199)),
            "gfx_min_mhz"
        ));
        assert_eq!(errors(&with_turbo(|p| p.gfx_min_mhz = Some(200))), []);
        assert!(has(
            &with_turbo(|p| p.gfx_max_mhz = Some(3001)),
            "gfx_max_mhz"
        ));
        assert!(has(
            &with_turbo(|p| {
                p.gfx_min_mhz = Some(900);
                p.gfx_max_mhz = Some(800);
            }),
            "gfx_min_mhz"
        ));
        assert!(has(
            &with_turbo(|p| p.skin_temp_c = Some(34)),
            "skin_temp_c"
        ));
        assert!(has(
            &with_turbo(|p| p.skin_temp_c = Some(96)),
            "skin_temp_c"
        ));
        assert!(has(&with_turbo(|p| p.apu_power_w = Some(5)), "apu_power_w"));
        assert!(has(
            &with_turbo(|p| p.apu_power_w = Some(31)),
            "apu_power_w"
        ));
        assert!(has(
            &with_turbo(|p| p.max_clock_mhz = Some(399)),
            "max_clock_mhz"
        ));
        assert!(has(
            &with_turbo(|p| p.max_clock_mhz = Some(6001)),
            "max_clock_mhz"
        ));
        assert!(has(
            &with_turbo(|p| p.governor = Some("Sched util".into())),
            "governor"
        ));
        assert_eq!(
            errors(&with_turbo(|p| p.governor = Some("schedutil".into()))),
            []
        );
        assert!(has(
            &with_turbo(|p| p.power_mode = Some("x".repeat(33))),
            "power_mode"
        ));
    }

    #[test]
    fn rejects_undervolt_min_outside_hard_floor() {
        for (v, bad) in [(-51, true), (1, true), (-50, false)] {
            let mut c = Config::builtin();
            c.envelope.undervolt_min = Some(v);
            let res = validate_for_cpu(&c, CpuClass::U);
            assert_eq!(res.is_err(), bad, "{v}: {res:?}");
        }
    }

    #[test]
    fn rejects_inconsistent_envelope_override() {
        let mut c = Config::builtin();
        c.envelope.temp_max_c = Some(110);
        let err = validate_for_cpu(&c, CpuClass::U).unwrap_err().to_string();
        assert!(err.contains("[envelope]: temp_max_c"), "{err}");
    }
}
