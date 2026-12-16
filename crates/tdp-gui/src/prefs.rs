//! The user's own GUI preferences (theme and UI scale), kept outside the
//! root config.

use serde::{Deserialize, Serialize};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

pub const DEFAULT_SCALE: u16 = 100;
pub const SCALE_MIN: u16 = 75;
pub const SCALE_MAX: u16 = 200;
pub const SCALE_CHOICES: &[u16] = &[100, 115, 125, 150, 175, 200];

const fn default_scale() -> u16 {
    DEFAULT_SCALE
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemePref {
    /// Follow the system's light or dark setting.
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Prefs {
    #[serde(default)]
    pub theme: ThemePref,
    #[serde(default = "default_scale")]
    pub scale: u16,
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            theme: ThemePref::System,
            scale: DEFAULT_SCALE,
        }
    }
}

impl Prefs {
    pub fn scale_percent(&self) -> u16 {
        self.scale.clamp(SCALE_MIN, SCALE_MAX)
    }

    pub fn scale_factor(&self) -> f32 {
        f32::from(self.scale_percent()) / 100.0
    }
}

/// Parses `TDP_GUI_SCALE` as either a multiplier (e.g. `1.25`) or a percentage
/// (e.g. `125`), clamped to `SCALE_MIN..=SCALE_MAX`.
pub fn parse_scale_env(raw: &str) -> Option<f32> {
    let v: f32 = raw.trim().parse().ok()?;
    if !v.is_finite() || v <= 0.0 {
        return None;
    }
    let factor = if v > 10.0 { v / 100.0 } else { v };
    Some(factor.clamp(f32::from(SCALE_MIN) / 100.0, f32::from(SCALE_MAX) / 100.0))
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
            scale: 125,
        };
        save(&path, &dark).unwrap();
        assert_eq!(load(&path), dark);
        std::fs::write(&path, "theme = \"dark\"\n").unwrap();
        assert_eq!(
            load(&path),
            Prefs {
                theme: ThemePref::Dark,
                scale: DEFAULT_SCALE,
            }
        );
        std::fs::write(&path, "theme = 3").unwrap();
        assert_eq!(load(&path), Prefs::default());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn scale_clamping_and_env_parsing() {
        let low = Prefs {
            scale: 10,
            ..Prefs::default()
        };
        let high = Prefs {
            scale: 500,
            ..Prefs::default()
        };
        assert_eq!(low.scale_factor(), 0.75);
        assert_eq!(high.scale_factor(), 2.0);
        assert_eq!(parse_scale_env("1.25"), Some(1.25));
        assert_eq!(parse_scale_env(" 125 "), Some(1.25));
        assert_eq!(parse_scale_env("0.5"), Some(0.75));
        assert_eq!(parse_scale_env("3.0"), Some(2.0));
        assert_eq!(parse_scale_env("0"), None);
        assert_eq!(parse_scale_env("abc"), None);
    }
}
