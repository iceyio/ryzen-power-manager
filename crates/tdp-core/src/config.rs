//! The TOML config at `/etc/ryzen-tdp-manager/config.toml`.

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

/// First line of a config written by tdp-gui.
pub const GENERATED_MARKER: &str = "# Written by tdp-gui.";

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
";

/// The config as TOML text with the tdp-gui comment header.
pub fn render(cfg: &Config) -> String {
    let body = toml::to_string(cfg).expect("Config always serializes to TOML");
    format!("{GENERATED_HEADER}\n{body}")
}

/// Whether `text` was written by [`render`].
pub fn is_generated(text: &str) -> bool {
    text.starts_with(GENERATED_MARKER)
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
        c.daemon.reapply_interval_secs = 45;
        assert_eq!(Config::parse(&render(&c)).unwrap(), c);
    }

    #[test]
    fn render_has_comment_header_and_marker() {
        let text = render(&Config::builtin());
        assert!(text.starts_with(GENERATED_MARKER));
        let before_first_table = text.split("\n[").next().unwrap();
        assert!(
            before_first_table
                .lines()
                .all(|l| l.is_empty() || l.starts_with('#'))
        );
        assert!(is_generated(&text));
        assert!(!is_generated(DEFAULT_CONFIG_TOML));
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
