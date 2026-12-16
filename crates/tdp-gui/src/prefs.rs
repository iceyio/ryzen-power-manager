//! The user's own GUI preferences (theme), kept outside the root config.

use serde::{Deserialize, Serialize};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemePref {
    /// Follow the system's light or dark setting.
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Prefs {
    #[serde(default)]
    pub theme: ThemePref,
}

/// `$XDG_CONFIG_HOME`, falling back to `$HOME/.config`. Empty env vars count
/// as unset.
pub fn xdg_config_dir(xdg_config_home: Option<&OsStr>, home: Option<&OsStr>) -> Option<PathBuf> {
    match xdg_config_home.filter(|x| !x.is_empty()) {
        Some(x) => Some(PathBuf::from(x)),
        None => Some(Path::new(home.filter(|h| !h.is_empty())?).join(".config")),
    }
}

/// `$XDG_CONFIG_HOME/ryzen-power-manager/gui.toml`, falling back to
/// `$HOME/.config/...`. An empty `XDG_CONFIG_HOME` counts as unset.
pub fn prefs_path(xdg_config_home: Option<&OsStr>, home: Option<&OsStr>) -> Option<PathBuf> {
    Some(
        xdg_config_dir(xdg_config_home, home)?
            .join("ryzen-power-manager")
            .join("gui.toml"),
    )
}

/// Missing or unreadable preferences fall back to the defaults.
pub fn load(path: &Path) -> Prefs {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Prefs::default();
    };
    toml::from_str(&text).unwrap_or_else(|e| {
        log::warn!("ignoring {}: {e}", path.display());
        Prefs::default()
    })
}

pub fn save(path: &Path, prefs: &Prefs) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, toml::to_string(prefs).map_err(std::io::Error::other)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn path_prefers_xdg_then_home() {
        assert_eq!(
            prefs_path(Some("/x".as_ref()), Some("/h".as_ref())),
            Some(PathBuf::from("/x/ryzen-power-manager/gui.toml"))
        );
        assert_eq!(
            prefs_path(Some("".as_ref()), Some("/h".as_ref())),
            Some(PathBuf::from("/h/.config/ryzen-power-manager/gui.toml"))
        );
        assert_eq!(prefs_path(None, None), None);
    }

    #[test]
    fn save_load_and_fallbacks() {
        let dir = std::env::temp_dir().join(format!("tdp-gui-prefs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("ryzen-power-manager/gui.toml");
        assert_eq!(load(&path), Prefs::default());
        let dark = Prefs {
            theme: ThemePref::Dark,
        };
        save(&path, &dark).unwrap();
        assert_eq!(load(&path), dark);
        std::fs::write(&path, "theme = 3").unwrap();
        assert_eq!(load(&path), Prefs::default());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
