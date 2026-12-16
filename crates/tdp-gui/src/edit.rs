//! Rules for editing profiles and daemon settings in the GUI. Pure: the
//! app applies these to its draft config.

use std::ops::RangeInclusive;
use std::sync::LazyLock;
use tdp_core::config::{Config, Profile};
use tdp_core::envelope::Envelope;
use tdp_core::validate::is_valid_profile_name;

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

/// Whether a built-in profile's four editable values differ from its
/// defaults, i.e. whether "Reset to default" would change anything.
pub fn changed_from_default(name: &str, p: &Profile) -> bool {
    BUILTIN.profiles.get(name).is_some_and(|d| {
        (d.stapm_w, d.slow_w, d.fast_w, d.temp_c) != (p.stapm_w, p.slow_w, p.fast_w, p.temp_c)
    })
}

/// Restores a built-in profile's four core values; current limits stay.
pub fn reset(cfg: &mut Config, name: &str) -> Result<(), EditError> {
    let Some(d) = BUILTIN.profiles.get(name) else {
        return Err(EditError::BuiltIn);
    };
    let p = cfg.profiles.get_mut(name).ok_or(EditError::Missing)?;
    (p.stapm_w, p.slow_w, p.fast_w, p.temp_c) = (d.stapm_w, d.slow_w, d.fast_w, d.temp_c);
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
        reset(&mut c, "balanced").unwrap();
        let p = &c.profiles["balanced"];
        assert_eq!(
            (p.stapm_w, p.slow_w, p.fast_w, p.temp_c, p.vrm_current_a),
            (15, 15, 20, 90, Some(50))
        );
        new_profile(&mut c, "eco");
        assert_eq!(reset(&mut c, "custom-1"), Err(EditError::BuiltIn));
    }

    #[test]
    fn changed_from_default_only_after_an_edit() {
        let mut c = cfg();
        assert!(!changed_from_default("balanced", &c.profiles["balanced"]));
        let p = c.profiles.get_mut("balanced").unwrap();
        p.vrm_current_a = Some(50); // not editable in the GUI, so ignored
        assert!(!changed_from_default("balanced", p));
        p.temp_c = 85;
        assert!(changed_from_default("balanced", p));
        new_profile(&mut c, "eco");
        assert!(!changed_from_default("custom-1", &c.profiles["custom-1"]));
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
