//! Persistence of the mode state in `state.json`.

use std::io;
use std::path::Path;
use tdp_core::mode::ModeState;

/// Loads saved state. Missing or unreadable state yields `None` (logged).
pub fn load(path: &Path) -> Option<ModeState> {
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
pub fn save(path: &Path, state: &ModeState) -> io::Result<()> {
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
    fn save_load_and_corruption() {
        let dir = std::env::temp_dir().join(format!("tdpd-state-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("state.json");
        assert_eq!(load(&path), None);
        save(&path, &ModeState::manual("turbo")).unwrap();
        assert_eq!(load(&path), Some(ModeState::manual("turbo")));
        std::fs::write(&path, "{oops").unwrap();
        assert_eq!(load(&path), None);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
