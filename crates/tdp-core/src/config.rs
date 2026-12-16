//! The TOML config at `/etc/ryzen-power-manager/config.toml`.

use crate::envelope::EnvelopeOverride;
use crate::mode::Mode;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// The shipped default config, also installed by the package.
pub const DEFAULT_CONFIG_TOML: &str = include_str!("../../../packaging/config.toml");

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("cannot read {path}: {source}")]
    Read {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("cannot parse config: {0}")]
    Parse(#[from] toml::de::Error),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub daemon: DaemonConfig,
    #[serde(default)]
    pub advanced: Advanced,
    #[serde(default, skip_serializing_if = "EnvelopeOverride::is_empty")]
    pub envelope: EnvelopeOverride,
    pub profiles: BTreeMap<String, Profile>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DaemonConfig {
    #[serde(default = "default_reapply_interval")]
    pub reapply_interval_secs: u64,
    pub ac_profile: String,
    pub battery_profile: String,
    #[serde(default)]
    pub default_mode: Mode,
    /// At or below this battery charge (percent), auto mode on battery uses
    /// `low_battery_profile`. Set both or neither.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub low_battery_percent: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub low_battery_profile: Option<String>,
}

fn default_reapply_interval() -> u64 {
    60
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Advanced {
    /// Enables the per-profile `SoC` rail limits. Without it they are ignored.
    #[serde(default)]
    pub allow_soc_limits: bool,
    /// Allows desktop and unrecognised CPUs.
    #[serde(default)]
    pub force: bool,
    /// Enables the per-profile `undervolt` (Curve Optimizer). Without it, it is ignored.
    #[serde(default)]
    pub allow_undervolt: bool,
}

/// One named profile. Watts, amps and °C as whole numbers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub stapm_w: u32,
    pub slow_w: u32,
    pub fast_w: u32,
    pub temp_c: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vrm_current_a: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vrm_max_current_a: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub soc_current_a: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub soc_max_current_a: Option<u32>,
    /// ACPI `platform_profile` value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub power_mode: Option<String>,
    /// amd-pstate energy performance preference.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub energy_pref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub governor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub boost: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_clock_mhz: Option<u32>,
    /// All-core Curve Optimizer offset (needs `allow_undervolt`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub undervolt: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gfx_min_mhz: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gfx_max_mhz: Option<u32>,
    /// APU surface (skin) temperature limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skin_temp_c: Option<u32>,
    /// APU power limit on laptops with an AMD dGPU.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub apu_power_w: Option<u32>,
}

impl Config {
    pub fn parse(text: &str) -> Result<Self, ConfigError> {
        Ok(toml::from_str(text)?)
    }

    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        let text = std::fs::read_to_string(path).map_err(|source| ConfigError::Read {
            path: path.to_owned(),
            source,
        })?;
        Self::parse(&text)
    }

    /// The shipped defaults.
    pub fn builtin() -> Self {
        Self::parse(DEFAULT_CONFIG_TOML).expect("shipped config.toml must parse")
    }
}

const GENERATED_HEADER: &str = "\
# Written by tdp-gui. Comments added by hand are not kept when it saves.
#
# [daemon]    ac_profile, battery_profile: profiles used in auto mode.
#             low_battery_percent + low_battery_profile: on battery at or
#             below this charge, use that profile (set both or neither).
#             reapply_interval_secs: seconds between reapplies (minimum 30).
#             default_mode: \"auto\" or \"manual\", used before any state is saved.
# [advanced]  allow_soc_limits, force: see the README. Edit by hand only.
# [envelope]  optional limits for your CPU class. Edit by hand only.
# [profiles.NAME]
#             stapm_w  sustained power limit (W)    slow_w  average power (W)
#             fast_w   boost power (W)              temp_c  temperature limit (C)
#             Each profile needs stapm_w <= slow_w <= fast_w.
#             power_mode, energy_pref, governor: values your machine offers.
#             boost: true or false.     max_clock_mhz: highest CPU clock (MHz).
#             undervolt: 0 or below (needs allow_undervolt).
#             gfx_min_mhz, gfx_max_mhz: graphics clock range (MHz).
#             skin_temp_c: surface temperature limit (C).
#             apu_power_w: APU power limit with an AMD dGPU (W).
";

/// The config as TOML text with the tdp-gui comment header.
pub fn render(cfg: &Config) -> String {
    let body = toml::to_string(cfg).expect("Config always serializes to TOML");
    format!("{GENERATED_HEADER}\n{body}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_has_documented_profiles() {
        let c = Config::builtin();
        let b = &c.profiles["balanced"];
        assert_eq!((b.stapm_w, b.slow_w, b.fast_w, b.temp_c), (15, 15, 20, 90));
        let e = &c.profiles["eco"];
        assert_eq!((e.stapm_w, e.slow_w, e.fast_w, e.temp_c), (6, 6, 8, 70));
        assert_eq!(c.daemon.low_battery_percent, Some(20));
        assert_eq!(c.daemon.low_battery_profile.as_deref(), Some("eco"));
        let s = &c.profiles["silent"];
        assert_eq!((s.stapm_w, s.slow_w, s.fast_w, s.temp_c), (8, 8, 10, 80));
        assert_eq!(c.daemon.reapply_interval_secs, 60);
        assert!(!c.advanced.allow_soc_limits);
        assert!(!c.advanced.force);
    }

    #[test]
    fn round_trips_through_toml() {
        let mut c = Config::builtin();
        c.envelope.stapm_max_w = Some(28);
        c.profiles.get_mut("turbo").unwrap().vrm_current_a = Some(60);
        let again = Config::parse(&toml::to_string(&c).unwrap()).unwrap();
        assert_eq!(again, c);
    }

    #[test]
    fn render_round_trips_every_field() {
        let mut c = Config::builtin();
        c.envelope.stapm_max_w = Some(28);
        c.advanced.allow_soc_limits = true;
        let t = c.profiles.get_mut("turbo").unwrap();
        t.vrm_current_a = Some(60);
        t.soc_max_current_a = Some(15);
        t.power_mode = Some("balanced".into());
        t.energy_pref = Some("balance_performance".into());
        t.governor = Some("schedutil".into());
        t.boost = Some(false);
        t.max_clock_mhz = Some(2100);
        t.undervolt = Some(-10);
        t.gfx_min_mhz = Some(400);
        t.gfx_max_mhz = Some(1100);
        t.skin_temp_c = Some(45);
        t.apu_power_w = Some(25);
        c.advanced.allow_undervolt = true;
        c.daemon.reapply_interval_secs = 45;
        assert_eq!(Config::parse(&render(&c)).unwrap(), c);
    }

    #[test]
    fn old_config_parses_without_new_fields() {
        let c = Config::builtin();
        assert!(!c.advanced.allow_undervolt);
        for p in c.profiles.values() {
            assert_eq!(
                (
                    &p.power_mode,
                    &p.energy_pref,
                    &p.governor,
                    p.boost,
                    p.max_clock_mhz
                ),
                (&None, &None, &None, None, None)
            );
            assert_eq!(
                (
                    p.undervolt,
                    p.gfx_min_mhz,
                    p.gfx_max_mhz,
                    p.skin_temp_c,
                    p.apu_power_w
                ),
                (None, None, None, None, None)
            );
        }
    }

    #[test]
    fn render_has_comment_header() {
        let text = render(&Config::builtin());
        assert!(text.starts_with("# Written by tdp-gui."));
        let before_first_table = text.split("\n[").next().unwrap();
        assert!(
            before_first_table
                .lines()
                .all(|l| l.is_empty() || l.starts_with('#'))
        );
    }

    #[test]
    fn rejects_unknown_fields() {
        let text = DEFAULT_CONFIG_TOML.replace("temp_c = 80", "temp_c = 80\nvoltage = 2");
        let err = Config::parse(&text).unwrap_err().to_string();
        assert!(err.contains("voltage"), "{err}");
    }

    #[test]
    fn rejects_negative_and_fractional_values() {
        for bad in ["stapm_w = -8", "stapm_w = 8.5"] {
            let text = DEFAULT_CONFIG_TOML.replacen("stapm_w = 8", bad, 1);
            assert!(Config::parse(&text).is_err(), "{bad}");
        }
    }
}
