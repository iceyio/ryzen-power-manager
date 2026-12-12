//! The auto/manual mode state machine. Persisted by the daemon as state.json.

use crate::config::{Config, DaemonConfig};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// Follow AC/battery using the configured profiles.
    #[default]
    Auto,
    /// Keep a pinned profile until switched back to auto.
    Manual,
}

impl std::fmt::Display for Mode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Auto => "auto",
            Self::Manual => "manual",
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModeState {
    pub mode: Mode,
    /// The pinned profile in manual mode.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
}

impl ModeState {
    pub fn auto() -> Self {
        Self {
            mode: Mode::Auto,
            profile: None,
        }
    }

    pub fn manual(profile: impl Into<String>) -> Self {
        Self {
            mode: Mode::Manual,
            profile: Some(profile.into()),
        }
    }

    /// State used when nothing was saved yet.
    pub fn initial(d: &DaemonConfig) -> Self {
        match d.default_mode {
            Mode::Auto => Self::auto(),
            Mode::Manual => Self::manual(&d.ac_profile),
        }
    }

    /// The profile to apply. Unknown AC state (no Mains supply) counts as AC.
    pub fn target<'a>(&'a self, d: &'a DaemonConfig, on_ac: Option<bool>) -> &'a str {
        match (self.mode, &self.profile) {
            (Mode::Manual, Some(p)) => p,
            _ if on_ac == Some(false) => &d.battery_profile,
            _ => &d.ac_profile,
        }
    }

    /// Falls back to auto if the pinned profile is missing from `cfg` (e.g.
    /// after a reload). Returns true if the state changed.
    pub fn reconcile(&mut self, cfg: &Config) -> bool {
        let valid = match (self.mode, &self.profile) {
            (Mode::Manual, Some(p)) => cfg.profiles.contains_key(p),
            (Mode::Manual, None) => false,
            (Mode::Auto, p) => p.is_none(),
        };
        if !valid {
            *self = Self::auto();
        }
        !valid
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_follows_power_source() {
        let c = Config::builtin();
        let s = ModeState::auto();
        assert_eq!(s.target(&c.daemon, Some(true)), "balanced");
        assert_eq!(s.target(&c.daemon, Some(false)), "silent");
        assert_eq!(s.target(&c.daemon, None), "balanced");
    }

    #[test]
    fn manual_pins_until_auto() {
        let c = Config::builtin();
        let mut s = ModeState::manual("turbo");
        assert_eq!(s.target(&c.daemon, Some(false)), "turbo");
        assert_eq!(s.target(&c.daemon, Some(true)), "turbo");
        s = ModeState::auto();
        assert_eq!(s.target(&c.daemon, Some(false)), "silent");
    }

    #[test]
    fn initial_uses_default_mode() {
        let mut c = Config::builtin();
        assert_eq!(ModeState::initial(&c.daemon), ModeState::auto());
        c.daemon.default_mode = Mode::Manual;
        assert_eq!(ModeState::initial(&c.daemon), ModeState::manual("balanced"));
    }

    #[test]
    fn reconcile_drops_missing_profile() {
        let mut c = Config::builtin();
        let mut s = ModeState::manual("turbo");
        assert!(!s.reconcile(&c));
        c.profiles.remove("turbo");
        assert!(s.reconcile(&c));
        assert_eq!(s, ModeState::auto());
    }

    #[test]
    fn state_json_round_trip() {
        let s = ModeState::manual("performance");
        let json = serde_json::to_string(&s).unwrap();
        assert_eq!(json, r#"{"mode":"manual","profile":"performance"}"#);
        assert_eq!(serde_json::from_str::<ModeState>(&json).unwrap(), s);
    }
}
