use serde::{Deserialize, Serialize};
use std::path::Path;

use crate::error::{Result, RetroError};
use crate::paths::SystemPaths;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum ThemeName {
    #[default]
    RetroGreen,
    Amber,
    #[serde(alias = "cyan")]
    Cyber,
    Plain,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct GeneralConfig {
    pub theme: ThemeName,
    pub confirm_prompt: bool,
    pub auto_backup: bool,
}

impl Default for GeneralConfig {
    fn default() -> Self {
        Self {
            theme: ThemeName::RetroGreen,
            confirm_prompt: true,
            auto_backup: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct PathsConfig {
    pub custom_scan_dirs: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SafelistConfig {
    pub protected: Vec<String>,
}

impl Default for SafelistConfig {
    fn default() -> Self {
        Self {
            protected: vec![
                "/etc/fstab".into(),
                "/etc/passwd".into(),
                "~/.ssh".into(),
                "~/.gnupg".into(),
                "~/Documents".into(),
                "~/Pictures".into(),
            ],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Config {
    pub general: GeneralConfig,
    pub paths: PathsConfig,
    pub safelist: SafelistConfig,
}

impl Config {
    pub fn load(paths: &SystemPaths) -> Result<Self> {
        let config_path = paths.app_config_file();
        if !config_path.exists() {
            if paths.custom_config_file.is_some() {
                return Err(RetroError::NotFound(format!(
                    "config file not found: {}",
                    config_path.display()
                )));
            }
            return Ok(Self::default());
        }
        Self::load_from(&config_path)
    }

    pub fn load_from(path: &Path) -> Result<Self> {
        let raw = std::fs::read_to_string(path)?;
        toml::from_str(&raw).map_err(|source| RetroError::ConfigParse {
            path: path.to_path_buf(),
            source,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn missing_config_returns_defaults() {
        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let cfg = Config::load(&paths).unwrap();
        assert_eq!(cfg.general.theme, ThemeName::RetroGreen);
        assert!(cfg.general.confirm_prompt);
        assert!(cfg.general.auto_backup);
        assert!(cfg.safelist.protected.iter().any(|p| p == "~/.ssh"));
    }

    #[test]
    fn parses_readme_style_toml_including_cyan_alias() {
        let dir = TempDir::new().unwrap();
        let cfg_path = dir.path().join("config.toml");
        std::fs::write(
            &cfg_path,
            r#"
[general]
theme = "cyan"
confirm_prompt = false
auto_backup = false

[paths]
custom_scan_dirs = ["~/.wine/drive_c/Program Files", "~/Applications"]

[safelist]
protected = ["~/Vault"]
"#,
        )
        .unwrap();

        let cfg = Config::load_from(&cfg_path).unwrap();
        assert_eq!(cfg.general.theme, ThemeName::Cyber);
        assert!(!cfg.general.confirm_prompt);
        assert!(!cfg.general.auto_backup);
        assert_eq!(cfg.paths.custom_scan_dirs.len(), 2);
        assert_eq!(cfg.safelist.protected, vec!["~/Vault"]);
    }

    #[test]
    fn invalid_toml_returns_config_parse_error() {
        let dir = TempDir::new().unwrap();
        let cfg_path = dir.path().join("bad.toml");
        std::fs::write(&cfg_path, "[general\ntheme = ").unwrap();

        let err = Config::load_from(&cfg_path).unwrap_err();
        assert!(matches!(err, RetroError::ConfigParse { .. }));
    }

    #[test]
    fn explicit_missing_custom_config_returns_not_found() {
        let dir = TempDir::new().unwrap();
        let mut paths = SystemPaths::from_root(dir.path());
        paths.custom_config_file = Some(dir.path().join("does-not-exist.toml"));
        let err = Config::load(&paths).unwrap_err();
        assert!(matches!(err, RetroError::NotFound(_)));
    }
}
