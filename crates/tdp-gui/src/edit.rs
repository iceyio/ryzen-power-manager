//! Rules for editing profiles and daemon settings in the GUI. Pure: the
//! app applies these to its draft config.

use std::ops::RangeInclusive;
use std::sync::LazyLock;
use tdp_core::config::{Config, Profile};
use tdp_core::envelope::Envelope;
use tdp_core::ipc::Status;
use tdp_core::validate::{GFX_CLOCK_MHZ, SKIN_TEMP_MIN_C, is_valid_profile_name};

static BUILTIN: LazyLock<Config> = LazyLock::new(Config::builtin);
const BUILTIN_ORDER: &[&str] = &["eco", "silent", "balanced", "performance", "turbo"];

/// Profiles shipped in the default config. They can be edited and reset,
/// but not renamed or deleted.
pub fn is_builtin(name: &str) -> bool {
    BUILTIN.profiles.contains_key(name)
}

/// Profile names in display order: built-in tiers first (`eco` to `turbo`),
/// then custom profiles below (`custom-N` ordered numerically at the end).
pub fn ordered_names(cfg: &Config) -> Vec<&str> {
    let mut names: Vec<&str> = BUILTIN_ORDER
        .iter()
        .copied()
        .filter(|name| cfg.profiles.contains_key(*name))
        .collect();
    let mut custom: Vec<&str> = cfg
        .profiles
        .keys()
        .map(String::as_str)
        .filter(|name| !is_builtin(name))
        .collect();
    custom.sort_by_key(|s| {
        let num = s
            .strip_prefix("custom-")
            .and_then(|n| n.parse::<u32>().ok());
        (num, *s)
    });
    names.extend(custom);
    names
}

/// "balanced" → "Balanced".
pub fn display_name(name: &str) -> String {
    let mut chars = name.chars();
    chars
        .next()
        .map(|c| c.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

/// The profile values the GUI edits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    /// `stapm_w`
    PowerLimit,
    /// `slow_w`
    AveragePower,
    /// `fast_w`
    BoostPower,
    /// `temp_c`
    TempLimit,
}

pub fn field_value(p: &Profile, f: Field) -> u32 {
    match f {
        Field::PowerLimit => p.stapm_w,
        Field::AveragePower => p.slow_w,
        Field::BoostPower => p.fast_w,
        Field::TempLimit => p.temp_c,
    }
}

pub fn field_range(f: Field, env: &Envelope) -> RangeInclusive<u32> {
    match f {
        Field::PowerLimit => env.stapm_min_w..=env.stapm_max_w,
        Field::AveragePower | Field::BoostPower => env.stapm_min_w..=env.fast_max_w,
        Field::TempLimit => env.temp_min_c..=env.temp_max_c,
    }
}

/// Sets one value, clamped to the envelope, and moves the other power
/// values so that power limit ≤ average power ≤ boost power still holds.
pub fn set_field(p: &mut Profile, f: Field, value: u32, env: &Envelope) {
    let range = field_range(f, env);
    let v = value.clamp(*range.start(), *range.end());
    let idx = match f {
        Field::TempLimit => {
            p.temp_c = v;
            return;
        }
        Field::PowerLimit => 0,
        Field::AveragePower => 1,
        Field::BoostPower => 2,
    };
    let mut watts = [p.stapm_w, p.slow_w, p.fast_w];
    for (i, w) in watts.iter_mut().enumerate() {
        if i == idx || (i < idx && *w > v) || (i > idx && *w < v) {
            *w = v;
        }
    }
    [p.stapm_w, p.slow_w, p.fast_w] = watts;
}

/// Settings that point at a profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Ac,
    Battery,
    LowBattery,
}

pub fn role_message(r: Role) -> &'static str {
    match r {
        Role::Ac => "Used as the profile on AC",
        Role::Battery => "Used as the profile on battery",
        Role::LowBattery => "Used as the profile on low battery",
    }
}

pub fn roles(cfg: &Config, name: &str) -> Vec<Role> {
    let d = &cfg.daemon;
    [
        (d.ac_profile == name, Role::Ac),
        (d.battery_profile == name, Role::Battery),
        (
            d.low_battery_profile.as_deref() == Some(name),
            Role::LowBattery,
        ),
    ]
    .into_iter()
    .filter_map(|(used, r)| used.then_some(r))
    .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditError {
    BuiltIn,
    InvalidName,
    NameTaken,
    InUse(Role),
    Missing,
}

pub fn error_message(e: &EditError) -> String {
    match e {
        EditError::BuiltIn => "Built-in profiles can't be renamed or deleted".into(),
        EditError::InvalidName => "Use letters, numbers, - and _ (up to 32)".into(),
        EditError::NameTaken => "That name is already used".into(),
        EditError::InUse(r) => role_message(*r).into(),
        EditError::Missing => "Profile not found".into(),
    }
}

/// Adds a copy of `from` named `custom-N` (first free N) and returns the name.
pub fn new_profile(cfg: &mut Config, from: &str) -> String {
    // Among len + 1 numbers at least one is free.
    let name = (1..=cfg.profiles.len() + 1)
        .map(|n| format!("custom-{n}"))
        .find(|n| !cfg.profiles.contains_key(n))
        .expect("one of len + 1 names is free");
    let copy = cfg
        .profiles
        .get(from)
        .or_else(|| cfg.profiles.values().next())
        .cloned()
        .expect("a valid config has a profile");
    cfg.profiles.insert(name.clone(), copy);
    name
}

/// Renames a custom profile and every setting that points at it. Returns
/// the stored (trimmed, lowercased) name.
pub fn rename(cfg: &mut Config, old: &str, new: &str) -> Result<String, EditError> {
    if is_builtin(old) {
        return Err(EditError::BuiltIn);
    }
    let new = new.trim().to_lowercase();
    if !is_valid_profile_name(&new) {
        return Err(EditError::InvalidName);
    }
    if new == old {
        return Ok(new);
    }
    if is_builtin(&new) || cfg.profiles.contains_key(&new) {
        return Err(EditError::NameTaken);
    }
    let p = cfg.profiles.remove(old).ok_or(EditError::Missing)?;
    cfg.profiles.insert(new.clone(), p);
    let d = &mut cfg.daemon;
    for slot in [&mut d.ac_profile, &mut d.battery_profile] {
        if slot == old {
            slot.clone_from(&new);
        }
    }
    if d.low_battery_profile.as_deref() == Some(old) {
        d.low_battery_profile = Some(new.clone());
    }
    Ok(new)
}

pub fn delete(cfg: &mut Config, name: &str) -> Result<(), EditError> {
    if is_builtin(name) {
        return Err(EditError::BuiltIn);
    }
    if let Some(r) = roles(cfg, name).first() {
        return Err(EditError::InUse(*r));
    }
    cfg.profiles
        .remove(name)
        .map(drop)
        .ok_or(EditError::Missing)
}

/// What the machine runs with when nothing is set: the values a profile
/// shows for its always-set CPU settings until the user picks others.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Stock {
    pub power_mode: Option<String>,
    pub energy_pref: Option<String>,
    pub governor: Option<String>,
    pub max_clock_mhz: Option<u32>,
    /// `None` when boost is not offered.
    pub boost: Option<bool>,
}

/// The values tdpd recorded before its first write, when the machine still
/// offers them; else common defaults.
pub fn stock(status: &Status) -> Stock {
    let caps = &status.capabilities.cpu;
    let offered = |list: &[String], v: &str| list.iter().any(|x| x == v).then(|| v.to_string());
    let recorded =
        |list: &[String], v: &Option<String>| v.as_deref().and_then(|v| offered(list, v));
    Stock {
        power_mode: recorded(&caps.power_modes, &status.stock_power_mode)
            .or_else(|| offered(&caps.power_modes, "balanced")),
        energy_pref: recorded(&caps.energy_prefs, &status.stock_energy_pref)
            .or_else(|| offered(&caps.energy_prefs, "balance_performance")),
        governor: recorded(&caps.governors, &status.stock_governor).or_else(|| {
            offered(&caps.governors, "schedutil").or_else(|| offered(&caps.governors, "powersave"))
        }),
        max_clock_mhz: caps.clock_mhz.map(|(_, max)| max),
        boost: caps.boost.then(|| status.stock_boost.unwrap_or(true)),
    }
}

/// Sets the always-set CPU settings that are still missing in every profile.
pub fn fill_stock(cfg: &mut Config, s: &Stock) {
    for p in cfg.profiles.values_mut() {
        fill_profile(p, s);
    }
}

fn fill_profile(p: &mut Profile, s: &Stock) {
    for (field, value) in [
        (&mut p.power_mode, &s.power_mode),
        (&mut p.energy_pref, &s.energy_pref),
        (&mut p.governor, &s.governor),
    ] {
        if field.is_none() {
            field.clone_from(value);
        }
    }
    if p.max_clock_mhz.is_none() {
        p.max_clock_mhz = s.max_clock_mhz;
    }
    if p.boost.is_none() {
        p.boost = s.boost;
    }
}

/// `balance_performance` → "Balance performance".
pub fn choice_label(v: &str) -> String {
    let known = match v {
        "low-power" => "Low power",
        "balanced" => "Balanced",
        "performance" => "Performance",
        "power" => "Power",
        "balance_power" => "Balance power",
        "balance_performance" => "Balance performance",
        "powersave" => "Power saving",
        "schedutil" => "Schedutil",
        "ondemand" => "Ondemand",
        "conservative" => "Conservative",
        "userspace" => "Userspace",
        _ => return display_name(&v.replace(['-', '_'], " ")),
    };
    known.to_string()
}

/// The settings shown as "Not set" when off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Opt {
    GfxMin,
    GfxMax,
    SkinTemp,
    ApuPower,
}

pub fn opt_value(p: &Profile, o: Opt) -> Option<u32> {
    match o {
        Opt::GfxMin => p.gfx_min_mhz,
        Opt::GfxMax => p.gfx_max_mhz,
        Opt::SkinTemp => p.skin_temp_c,
        Opt::ApuPower => p.apu_power_w,
    }
}

pub fn opt_range(o: Opt, env: &Envelope) -> RangeInclusive<u32> {
    match o {
        Opt::GfxMin | Opt::GfxMax => GFX_CLOCK_MHZ.0..=GFX_CLOCK_MHZ.1,
        Opt::SkinTemp => SKIN_TEMP_MIN_C..=env.temp_max_c,
        Opt::ApuPower => env.stapm_min_w..=env.fast_max_w,
    }
}

/// Sets one Not-set value, moving the other graphics clock so min ≤ max.
pub fn set_opt(p: &mut Profile, o: Opt, v: Option<u32>) {
    match o {
        Opt::GfxMin => {
            p.gfx_min_mhz = v;
            if let (Some(min), Some(max)) = (v, p.gfx_max_mhz) {
                p.gfx_max_mhz = Some(max.max(min));
            }
        }
        Opt::GfxMax => {
            p.gfx_max_mhz = v;
            if let (Some(max), Some(min)) = (v, p.gfx_min_mhz) {
                p.gfx_min_mhz = Some(min.min(max));
            }
        }
        Opt::SkinTemp => p.skin_temp_c = v,
        Opt::ApuPower => p.apu_power_w = v,
    }
}

/// Whether "Reset to default" would change a built-in profile: its four
/// core values, the always-set CPU settings against stock (missing counts
/// as stock), or any Not-set value that is set.
pub fn changed_from_default(name: &str, p: &Profile, s: &Stock) -> bool {
    let Some(d) = BUILTIN.profiles.get(name) else {
        return false;
    };
    let differs = |v: &Option<String>, stock: &Option<String>| v.is_some() && v != stock;
    (d.stapm_w, d.slow_w, d.fast_w, d.temp_c) != (p.stapm_w, p.slow_w, p.fast_w, p.temp_c)
        || differs(&p.power_mode, &s.power_mode)
        || differs(&p.energy_pref, &s.energy_pref)
        || differs(&p.governor, &s.governor)
        || (p.max_clock_mhz.is_some() && p.max_clock_mhz != s.max_clock_mhz)
        || (p.boost.is_some() && p.boost != s.boost)
        || p.undervolt.is_some_and(|u| u != 0)
        || [Opt::GfxMin, Opt::GfxMax, Opt::SkinTemp, Opt::ApuPower]
            .iter()
            .any(|o| opt_value(p, *o).is_some())
}

/// Restores a built-in profile's four core values and the stock CPU
/// settings, and clears the Not-set values; current limits stay.
pub fn reset(cfg: &mut Config, name: &str, s: &Stock) -> Result<(), EditError> {
    let Some(d) = BUILTIN.profiles.get(name) else {
        return Err(EditError::BuiltIn);
    };
    let p = cfg.profiles.get_mut(name).ok_or(EditError::Missing)?;
    (p.stapm_w, p.slow_w, p.fast_w, p.temp_c) = (d.stapm_w, d.slow_w, d.fast_w, d.temp_c);
    (p.power_mode, p.energy_pref, p.governor, p.max_clock_mhz) = (None, None, None, None);
    (p.boost, p.undervolt) = (None, None);
    (p.gfx_min_mhz, p.gfx_max_mhz, p.skin_temp_c, p.apu_power_w) = (None, None, None, None);
    fill_profile(p, s);
    Ok(())
}

/// `None` turns the low-battery profile off (clears both settings).
pub fn set_low_battery(cfg: &mut Config, profile: Option<String>) {
    let d = &mut cfg.daemon;
    if profile.is_some() {
        d.low_battery_percent.get_or_insert(20);
    } else {
        d.low_battery_percent = None;
    }
    d.low_battery_profile = profile;
}

pub const LOW_BATTERY_CHOICES: [u8; 10] = [5, 10, 15, 20, 25, 30, 35, 40, 45, 50];
pub const REAPPLY_CHOICES: [u64; 4] = [30, 60, 120, 300];

/// The list plus `current` if it is not in it, so values set by hand show up.
pub fn choices_with<T: Copy + Ord>(list: &[T], current: T) -> Vec<T> {
    let mut v = list.to_vec();
    if !v.contains(&current) {
        v.push(current);
        v.sort_unstable();
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use tdp_core::cpu::CpuClass;

    fn env() -> Envelope {
        Envelope::for_class(CpuClass::U).unwrap()
    }

    fn cfg() -> Config {
        Config::builtin()
    }

    #[test]
    fn set_field_clamps_and_keeps_order() {
        let mut p = cfg().profiles["balanced"].clone(); // 15/15/20
        set_field(&mut p, Field::PowerLimit, 22, &env());
        assert_eq!((p.stapm_w, p.slow_w, p.fast_w), (22, 22, 22));
        set_field(&mut p, Field::BoostPower, 10, &env());
        assert_eq!((p.stapm_w, p.slow_w, p.fast_w), (10, 10, 10));
        set_field(&mut p, Field::PowerLimit, 99, &env());
        assert_eq!(p.stapm_w, 25);
        set_field(&mut p, Field::TempLimit, 40, &env());
        assert_eq!(p.temp_c, 60);
    }

    #[test]
    fn new_profile_copies_and_numbers() {
        let mut c = cfg();
        assert_eq!(new_profile(&mut c, "turbo"), "custom-1");
        assert_eq!(new_profile(&mut c, "eco"), "custom-2");
        assert_eq!(c.profiles["custom-1"], c.profiles["turbo"]);
    }

    #[test]
    fn rename_lowercases_and_rejects_bad_names() {
        let mut c = cfg();
        new_profile(&mut c, "balanced");
        c.daemon.battery_profile = "custom-1".into();
        assert_eq!(rename(&mut c, "custom-1", " Gaming "), Ok("gaming".into()));
        assert_eq!(c.daemon.battery_profile, "gaming");
        let before = c.clone();
        assert_eq!(
            rename(&mut c, "gaming", "my profile"),
            Err(EditError::InvalidName)
        );
        assert_eq!(rename(&mut c, "gaming", "Turbo"), Err(EditError::NameTaken));
        assert_eq!(rename(&mut c, "eco", "x"), Err(EditError::BuiltIn));
        assert_eq!(c, before);
    }

    #[test]
    fn delete_blocks_builtins_and_profiles_in_use() {
        let mut c = cfg();
        new_profile(&mut c, "eco");
        c.daemon.low_battery_profile = Some("custom-1".into());
        assert_eq!(
            delete(&mut c, "custom-1"),
            Err(EditError::InUse(Role::LowBattery))
        );
        assert_eq!(delete(&mut c, "eco"), Err(EditError::BuiltIn));
        set_low_battery(&mut c, None);
        assert_eq!(
            (
                c.daemon.low_battery_percent,
                c.daemon.low_battery_profile.clone()
            ),
            (None, None)
        );
        assert_eq!(delete(&mut c, "custom-1"), Ok(()));
        set_low_battery(&mut c, Some("eco".into()));
        assert_eq!(c.daemon.low_battery_percent, Some(20));
    }

    #[test]
    fn reset_restores_core_values_only() {
        let mut c = cfg();
        let p = c.profiles.get_mut("balanced").unwrap();
        p.stapm_w = 9;
        p.temp_c = 70;
        p.vrm_current_a = Some(50);
        reset(&mut c, "balanced", &Stock::default()).unwrap();
        let p = &c.profiles["balanced"];
        assert_eq!(
            (p.stapm_w, p.slow_w, p.fast_w, p.temp_c, p.vrm_current_a),
            (15, 15, 20, 90, Some(50))
        );
        new_profile(&mut c, "eco");
        assert_eq!(
            reset(&mut c, "custom-1", &Stock::default()),
            Err(EditError::BuiltIn)
        );
    }

    #[test]
    fn changed_from_default_only_after_an_edit() {
        let mut c = cfg();
        let s = Stock::default();
        assert!(!changed_from_default(
            "balanced",
            &c.profiles["balanced"],
            &s
        ));
        let p = c.profiles.get_mut("balanced").unwrap();
        p.vrm_current_a = Some(50); // not editable in the GUI, so ignored
        assert!(!changed_from_default("balanced", p, &s));
        p.temp_c = 85;
        assert!(changed_from_default("balanced", p, &s));
        new_profile(&mut c, "eco");
        assert!(!changed_from_default(
            "custom-1",
            &c.profiles["custom-1"],
            &s
        ));
    }

    fn caps_status(governors: &[&str], eprefs: &[&str], recorded: Option<&str>) -> Status {
        let v = |l: &[&str]| l.iter().map(|s| (*s).to_string()).collect::<Vec<_>>();
        Status {
            mode: tdp_core::mode::Mode::Auto,
            active_profile: "balanced".into(),
            on_ac: Some(true),
            cpu_model: String::new(),
            cpu_class: CpuClass::U,
            dry_run: false,
            last_apply: None,
            apply_pending: false,
            info: None,
            info_error: None,
            cpu_family: None,
            capabilities: tdp_core::ipc::Capabilities {
                cpu: tdp_core::cpufreq::CpuCaps {
                    driver: None,
                    power_modes: v(&["low-power", "balanced", "performance"]),
                    energy_prefs: v(eprefs),
                    governors: v(governors),
                    boost: true,
                    clock_mhz: Some((1400, 3700)),
                },
                ..Default::default()
            },
            stock_governor: recorded.map(Into::into),
            stock_power_mode: None,
            stock_energy_pref: None,
            stock_boost: None,
            locks: std::collections::BTreeMap::new(),
            power_access: None,
        }
    }

    fn sample_stock() -> Stock {
        stock(&caps_status(
            &["performance", "powersave"],
            &["performance", "balance_performance", "power"],
            Some("powersave"),
        ))
    }

    #[test]
    fn stock_prefers_recorded_governor() {
        let s = stock(&caps_status(
            &["ondemand", "schedutil", "powersave"],
            &["balance_performance"],
            Some("ondemand"),
        ));
        assert_eq!(s.governor.as_deref(), Some("ondemand"));
        assert_eq!(s.power_mode.as_deref(), Some("balanced"));
        assert_eq!(s.energy_pref.as_deref(), Some("balance_performance"));
        assert_eq!(s.max_clock_mhz, Some(3700));
        assert_eq!(s.boost, Some(true));
        let mut no_boost = caps_status(&["ondemand"], &[], Some("ondemand"));
        no_boost.capabilities.cpu.boost = false;
        assert_eq!(stock(&no_boost).boost, None);
        let mut c = cfg();
        fill_stock(&mut c, &stock(&no_boost));
        assert_eq!(c.profiles["balanced"].boost, None);
        // A recorded governor the machine no longer offers is not used.
        let s = stock(&caps_status(&["schedutil"], &[], Some("ondemand")));
        assert_eq!(s.governor.as_deref(), Some("schedutil"));
        let s = stock(&caps_status(&["schedutil", "powersave"], &[], None));
        assert_eq!(s.governor.as_deref(), Some("schedutil"));
        let s = stock(&caps_status(&["performance", "powersave"], &[], None));
        assert_eq!(s.governor.as_deref(), Some("powersave"));
        let s = stock(&caps_status(&["performance"], &[], None));
        assert_eq!(s.governor, None);
    }

    #[test]
    fn stock_uses_recorded_machine_values() {
        let mut st = caps_status(&["powersave"], &["balance_performance", "power"], None);
        st.stock_power_mode = Some("low-power".into());
        st.stock_energy_pref = Some("power".into());
        st.stock_boost = Some(false);
        let s = stock(&st);
        assert_eq!(s.power_mode.as_deref(), Some("low-power"));
        assert_eq!(s.energy_pref.as_deref(), Some("power"));
        assert_eq!(s.boost, Some(false));
        let mut c = cfg();
        fill_stock(&mut c, &s);
        let b = &c.profiles["balanced"];
        assert_eq!(b.power_mode.as_deref(), Some("low-power"));
        assert_eq!(b.energy_pref.as_deref(), Some("power"));
        assert_eq!(b.boost, Some(false));
        assert!(!changed_from_default("balanced", b, &s));
        // Recorded values the machine does not offer fall back.
        st.stock_power_mode = Some("quiet".into());
        st.stock_energy_pref = Some("default".into());
        let s = stock(&st);
        assert_eq!(s.power_mode.as_deref(), Some("balanced"));
        assert_eq!(s.energy_pref.as_deref(), Some("balance_performance"));
    }

    #[test]
    fn stock_without_amd_pstate() {
        let s = stock(&caps_status(&["ondemand"], &[], Some("ondemand")));
        assert_eq!(s.energy_pref, None);
    }

    #[test]
    fn fill_stock_only_fills_missing() {
        let mut c = cfg();
        c.profiles.get_mut("turbo").unwrap().governor = Some("performance".into());
        c.profiles.get_mut("turbo").unwrap().boost = Some(false);
        fill_stock(&mut c, &sample_stock());
        let t = &c.profiles["turbo"];
        assert_eq!(t.governor.as_deref(), Some("performance"));
        assert_eq!(t.boost, Some(false));
        let b = &c.profiles["balanced"];
        assert_eq!(b.governor.as_deref(), Some("powersave"));
        assert_eq!(b.power_mode.as_deref(), Some("balanced"));
        assert_eq!(b.energy_pref.as_deref(), Some("balance_performance"));
        assert_eq!(
            (b.boost, b.undervolt, b.max_clock_mhz),
            (Some(true), None, Some(3700))
        );
        assert_eq!((b.gfx_min_mhz, b.skin_temp_c), (None, None));
        let before = c.clone();
        fill_stock(&mut c, &sample_stock());
        assert_eq!(c, before);
    }

    #[test]
    fn choice_labels() {
        assert_eq!(choice_label("low-power"), "Low power");
        assert_eq!(choice_label("balance_performance"), "Balance performance");
        assert_eq!(choice_label("powersave"), "Power saving");
        assert_eq!(choice_label("schedutil"), "Schedutil");
        assert_eq!(choice_label("quiet"), "Quiet");
        assert_eq!(choice_label("cool-and_quiet"), "Cool and quiet");
        assert_eq!(choice_label(""), "");
    }

    #[test]
    fn set_opt_keeps_gfx_order() {
        let mut p = cfg().profiles["balanced"].clone();
        set_opt(&mut p, Opt::GfxMax, Some(1200));
        set_opt(&mut p, Opt::GfxMin, Some(1500));
        assert_eq!((p.gfx_min_mhz, p.gfx_max_mhz), (Some(1500), Some(1500)));
        set_opt(&mut p, Opt::GfxMax, Some(800));
        assert_eq!((p.gfx_min_mhz, p.gfx_max_mhz), (Some(800), Some(800)));
        set_opt(&mut p, Opt::GfxMin, None);
        assert_eq!((p.gfx_min_mhz, p.gfx_max_mhz), (None, Some(800)));
        set_opt(&mut p, Opt::SkinTemp, Some(45));
        set_opt(&mut p, Opt::ApuPower, Some(12));
        assert_eq!((p.skin_temp_c, p.apu_power_w), (Some(45), Some(12)));
        assert_eq!(opt_range(Opt::GfxMin, &env()), 200..=3000);
        assert_eq!(opt_range(Opt::SkinTemp, &env()), 35..=env().temp_max_c);
        assert_eq!(
            opt_range(Opt::ApuPower, &env()),
            env().stapm_min_w..=env().fast_max_w
        );
    }

    #[test]
    fn reset_restores_stock_and_clears_not_set() {
        let mut c = cfg();
        let s = sample_stock();
        let p = c.profiles.get_mut("balanced").unwrap();
        p.stapm_w = 9;
        p.governor = Some("performance".into());
        p.boost = Some(false);
        p.undervolt = Some(-10);
        p.max_clock_mhz = Some(2000);
        p.gfx_max_mhz = Some(900);
        p.skin_temp_c = Some(40);
        reset(&mut c, "balanced", &s).unwrap();
        let p = &c.profiles["balanced"];
        assert_eq!(p.stapm_w, 15);
        assert_eq!(p.governor, s.governor);
        assert_eq!(p.power_mode, s.power_mode);
        assert_eq!(
            (p.boost, p.undervolt, p.max_clock_mhz),
            (Some(true), None, Some(3700))
        );
        assert_eq!((p.gfx_max_mhz, p.skin_temp_c), (None, None));
        assert!(!changed_from_default("balanced", p, &s));
    }

    #[test]
    fn changed_from_default_counts_new_fields() {
        let s = sample_stock();
        let mut c = cfg();
        fill_stock(&mut c, &s);
        let p = c.profiles.get_mut("balanced").unwrap();
        assert!(!changed_from_default("balanced", p, &s));
        p.governor = Some("performance".into());
        assert!(changed_from_default("balanced", p, &s));
        p.governor.clone_from(&s.governor);
        p.boost = Some(false);
        assert!(changed_from_default("balanced", p, &s));
        p.boost = Some(true);
        p.undervolt = Some(-5);
        assert!(changed_from_default("balanced", p, &s));
        p.undervolt = Some(0);
        p.gfx_min_mhz = Some(400);
        assert!(changed_from_default("balanced", p, &s));
        p.gfx_min_mhz = None;
        p.max_clock_mhz = Some(3000);
        assert!(changed_from_default("balanced", p, &s));
        // Unfilled always-set fields count as stock.
        assert!(!changed_from_default(
            "balanced",
            &cfg().profiles["balanced"],
            &s
        ));
    }

    #[test]
    fn choices_keep_unlisted_current_value() {
        assert_eq!(
            choices_with(&REAPPLY_CHOICES, 45),
            vec![30, 45, 60, 120, 300]
        );
        assert_eq!(choices_with(&LOW_BATTERY_CHOICES, 20).len(), 10);
    }

    #[test]
    fn display_names() {
        assert_eq!(display_name("balanced"), "Balanced");
        assert_eq!(display_name("custom-1"), "Custom-1");
    }

    #[test]
    fn ordered_names_puts_builtins_by_tier_and_custom_below() {
        let mut c = cfg();
        let p = c.profiles["balanced"].clone();
        for name in ["alpha", "custom-10", "custom-2", "gaming"] {
            c.profiles.insert(name.into(), p.clone());
        }
        assert_eq!(
            ordered_names(&c),
            vec![
                "eco",
                "silent",
                "balanced",
                "performance",
                "turbo",
                "alpha",
                "gaming",
                "custom-2",
                "custom-10",
            ]
        );
    }
}
