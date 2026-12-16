//! Persistence of the mode state, and what tdpd must remember about the
//! hardware, in `state.json`.

use serde::{Deserialize, Serialize};
use std::io;
use std::path::Path;
use tdp_core::mode::ModeState;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Saved {
    #[serde(flatten)]
    pub mode: ModeState,
    /// The governor policy0 had before tdpd first wrote one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stock_governor: Option<String>,
    /// The platform profile, policy0 energy preference and boost state
    /// before tdpd first wrote them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stock_power_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stock_energy_pref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stock_boost: Option<bool>,
    /// The last undervolt sent, so turning it off can send 0 once.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_undervolt: Option<i32>,
}

/// Loads saved state. Missing or unreadable state yields `None` (logged).
pub fn load(path: &Path) -> Option<Saved> {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return None,
        Err(e) => {
            log::warn!("cannot read {}: {e}; using defaults", path.display());
            return None;
        }
    };
    serde_json::from_str(&text)
        .map_err(|e| log::warn!("ignoring corrupt {}: {e}", path.display()))
        .ok()
}

/// Saves state atomically (write to a temp file, then rename).
pub fn save(path: &Path, state: &Saved) -> io::Result<()> {
    let tmp = path.with_extension("json.tmp");
    std::fs::write(
        &tmp,
        serde_json::to_vec_pretty(state).map_err(io::Error::other)?,
    )?;
    std::fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_state_file_loads() {
        let dir = std::env::temp_dir().join(format!("tdpd-oldstate-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("state.json");
        std::fs::write(&path, r#"{"mode":"manual","profile":"turbo"}"#).unwrap();
        let s = load(&path).unwrap();
        std::fs::remove_dir_all(dir).unwrap();
        assert_eq!(s.mode, ModeState::manual("turbo"));
        assert_eq!((s.stock_governor, s.last_undervolt), (None, None));
        assert_eq!((s.stock_power_mode, s.stock_energy_pref), (None, None));
        assert_eq!(s.stock_boost, None);
    }

    #[test]
    fn save_load_and_corruption() {
        let dir = std::env::temp_dir().join(format!("tdpd-state-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("state.json");
        assert_eq!(load(&path), None);
        let saved = Saved {
            mode: ModeState::manual("turbo"),
            stock_governor: Some("ondemand".into()),
            stock_power_mode: Some("balanced".into()),
            stock_energy_pref: Some("power".into()),
            stock_boost: Some(false),
            last_undervolt: Some(-10),
        };
        save(&path, &saved).unwrap();
        assert_eq!(load(&path), Some(saved));
        std::fs::write(&path, "{oops").unwrap();
        assert_eq!(load(&path), None);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
