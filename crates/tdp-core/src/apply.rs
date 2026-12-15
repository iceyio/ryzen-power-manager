//! Input and checks for `tdpctl apply-config`, which tdp-gui runs through
//! pkexec to write the root-owned config.

use crate::config::Config;
use crate::cpu::CpuClass;
use crate::validate::validate_for_cpu;
use serde::{Deserialize, Serialize};

/// What tdp-gui sends on stdin, as JSON.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApplyInput {
    /// The config text the GUI loaded; the file must still hold exactly this.
    pub expected: String,
    /// The new config text.
    pub config: String,
}

/// Largest accepted stdin (two config texts plus JSON escaping).
pub const MAX_APPLY_INPUT_BYTES: usize = 256 * 1024;

/// Exit codes of `tdpctl apply-config` besides 0 (saved) and 1 (other errors).
pub mod exit {
    pub const INVALID: u8 = 2;
    pub const CHANGED: u8 = 3;
    pub const NOT_ROOT: u8 = 4;
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ApplyError {
    #[error("input is larger than {MAX_APPLY_INPUT_BYTES} bytes")]
    TooLarge,
    #[error("bad input: {0}")]
    BadInput(String),
    #[error("config changed on disk since it was loaded")]
    Changed,
    #[error("{0}")]
    Parse(String),
    #[error("{0} cannot be changed from the GUI")]
    Scope(&'static str),
    #[error("invalid config:\n{}", .0.join("\n"))]
    Invalid(Vec<String>),
}

impl ApplyError {
    pub fn exit_code(&self) -> u8 {
        match self {
            Self::Changed => exit::CHANGED,
            _ => exit::INVALID,
        }
    }
}

/// Checks a new config against the current file text. Only profiles and
/// `[daemon]` may change: `[advanced]` and `[envelope]` are locked, so a
/// remembered admin password cannot be used to raise the limits.
pub fn check(current_text: &str, input: &ApplyInput, class: CpuClass) -> Result<(), ApplyError> {
    if input.expected != current_text {
        return Err(ApplyError::Changed);
    }
    let new =
        Config::parse(&input.config).map_err(|e| ApplyError::Parse(format!("new config: {e}")))?;
    let current = Config::parse(current_text)
        .map_err(|e| ApplyError::Parse(format!("current config: {e}")))?;
    if new.advanced != current.advanced {
        return Err(ApplyError::Scope("[advanced]"));
    }
    if new.envelope != current.envelope {
        return Err(ApplyError::Scope("[envelope]"));
    }
    validate_for_cpu(&new, class)
        .map(drop)
        .map_err(|errs| ApplyError::Invalid(errs.0.iter().map(ToString::to_string).collect()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::DEFAULT_CONFIG_TOML;
    use crate::cpu::CpuClass;

    fn input(expected: &str, config: &str) -> ApplyInput {
        ApplyInput {
            expected: expected.into(),
            config: config.into(),
        }
    }

    #[test]
    fn accepts_profile_and_daemon_changes() {
        let cur = DEFAULT_CONFIG_TOML;
        let new = cur
            .replace("stapm_w = 20", "stapm_w = 18")
            .replace("reapply_interval_secs = 60", "reapply_interval_secs = 120");
        assert_eq!(check(cur, &input(cur, &new), CpuClass::U), Ok(()));
    }

    #[test]
    fn refuses_stale_expected_text() {
        let cur = DEFAULT_CONFIG_TOML;
        assert_eq!(
            check(cur, &input("old", cur), CpuClass::U),
            Err(ApplyError::Changed)
        );
        assert_eq!(ApplyError::Changed.exit_code(), exit::CHANGED);
    }

    #[test]
    fn refuses_advanced_and_envelope_changes() {
        let cur = DEFAULT_CONFIG_TOML;
        let forced = cur.replace("force = false", "force = true");
        assert_eq!(
            check(cur, &input(cur, &forced), CpuClass::U),
            Err(ApplyError::Scope("[advanced]"))
        );
        let env = format!("{cur}\n[envelope]\nstapm_max_w = 40\n");
        assert_eq!(
            check(cur, &input(cur, &env), CpuClass::U),
            Err(ApplyError::Scope("[envelope]"))
        );
    }

    #[test]
    fn refuses_invalid_and_unparsable_configs() {
        let cur = DEFAULT_CONFIG_TOML;
        let hot = cur.replace("temp_c = 80", "temp_c = 99");
        let Err(ApplyError::Invalid(errs)) = check(cur, &input(cur, &hot), CpuClass::U) else {
            panic!("expected Invalid");
        };
        assert!(errs[0].contains("profile 'silent': temp_c"), "{errs:?}");
        assert!(matches!(
            check(cur, &input(cur, "nope ="), CpuClass::U),
            Err(ApplyError::Parse(m)) if m.starts_with("new config")
        ));
        assert_eq!(ApplyError::Parse(String::new()).exit_code(), exit::INVALID);
    }

    #[test]
    fn input_round_trips_as_json() {
        let i = input("a", "b");
        let json = serde_json::to_string(&i).unwrap();
        assert_eq!(serde_json::from_str::<ApplyInput>(&json).unwrap(), i);
    }
}
