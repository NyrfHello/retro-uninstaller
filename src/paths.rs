use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::error::{Result, SmflError};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemPaths {
    pub home: PathBuf,
    pub config_dir: PathBuf,
    pub data_dir: PathBuf,
    pub cache_dir: PathBuf,
    pub state_dir: PathBuf,
    pub system_etc: PathBuf,
    pub system_var: PathBuf,
    pub system_opt: PathBuf,
    pub system_usr_share: PathBuf,
    pub system_local_bin: PathBuf,
    pub path_dirs: Vec<PathBuf>,
    pub custom_config_file: Option<PathBuf>,
}

impl SystemPaths {
    pub fn from_env() -> Result<Self> {
        Self::from_lookup(|key| std::env::var_os(key))
    }

    pub fn from_lookup<F>(get_env: F) -> Result<Self>
    where
        F: Fn(&str) -> Option<OsString>,
    {
        let home_os = get_env("HOME")
            .filter(|v| !v.is_empty())
            .ok_or_else(|| SmflError::Environment("HOME is not set".into()))?;
        let home = PathBuf::from(home_os);

        let xdg_or = |var: &str, suffix: &str| -> PathBuf {
            get_env(var)
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .unwrap_or_else(|| home.join(suffix))
        };

        let path_dirs = get_env("PATH")
            .map(|p| std::env::split_paths(&p).collect())
            .unwrap_or_default();

        let custom_config_file = match get_env("SMFL_CONFIG").filter(|v| !v.is_empty()) {
            Some(raw_os) => {
                let raw_lossy = raw_os.to_string_lossy();
                if raw_lossy.trim().is_empty() || raw_lossy.contains('\0') {
                    return Err(SmflError::Environment(
                        "SMFL_CONFIG cannot be empty or contain NUL".into(),
                    ));
                }
                let expanded = if let Some(s) = raw_os.to_str() {
                    if s == "~" {
                        return Err(SmflError::Environment(
                            "SMFL_CONFIG must point to a config file, not '~'".into(),
                        ));
                    } else if let Some(rest) = s.strip_prefix("~/") {
                        home.join(rest)
                    } else {
                        PathBuf::from(s)
                    }
                } else {
                    PathBuf::from(raw_os)
                };
                if !expanded.is_absolute()
                    || expanded
                        .components()
                        .any(|c| matches!(c, std::path::Component::ParentDir))
                {
                    return Err(SmflError::Environment(format!(
                        "SMFL_CONFIG must be an absolute path without '..': {}",
                        expanded.display()
                    )));
                }
                let norm = crate::safety::normalize_lexical(&expanded).ok_or_else(|| {
                    SmflError::Environment(format!(
                        "invalid SMFL_CONFIG path: {}",
                        expanded.display()
                    ))
                })?;
                if norm == home {
                    return Err(SmflError::Environment(
                        "SMFL_CONFIG must point to a config file, not HOME".into(),
                    ));
                }
                Some(norm)
            }
            None => None,
        };

        Ok(Self {
            config_dir: xdg_or("XDG_CONFIG_HOME", ".config"),
            data_dir: xdg_or("XDG_DATA_HOME", ".local/share"),
            cache_dir: xdg_or("XDG_CACHE_HOME", ".cache"),
            state_dir: xdg_or("XDG_STATE_HOME", ".local/state"),
            home,
            system_etc: PathBuf::from("/etc"),
            system_var: PathBuf::from("/var"),
            system_opt: PathBuf::from("/opt"),
            system_usr_share: PathBuf::from("/usr/share"),
            system_local_bin: PathBuf::from("/usr/local/bin"),
            path_dirs,
            custom_config_file,
        })
    }

    pub fn from_root(root: &Path) -> Self {
        let home = root.join("home");
        Self {
            config_dir: home.join(".config"),
            data_dir: home.join(".local/share"),
            cache_dir: home.join(".cache"),
            state_dir: home.join(".local/state"),
            home,
            system_etc: root.join("etc"),
            system_var: root.join("var"),
            system_opt: root.join("opt"),
            system_usr_share: root.join("usr/share"),
            system_local_bin: root.join("usr/local/bin"),
            path_dirs: vec![root.join("usr/bin")],
            custom_config_file: None,
        }
    }

    pub fn app_config_file(&self) -> PathBuf {
        self.custom_config_file
            .clone()
            .unwrap_or_else(|| self.config_dir.join("smfl/config.toml"))
    }

    pub fn backup_dir(&self) -> PathBuf {
        self.data_dir.join("smfl/backups")
    }

    pub fn legacy_backup_dir(&self) -> PathBuf {
        self.cache_dir.join("smfl/backups")
    }

    pub fn expand_tilde(&self, raw: &str) -> PathBuf {
        if raw == "~" {
            self.home.clone()
        } else if let Some(rest) = raw.strip_prefix("~/") {
            self.home.join(rest)
        } else {
            PathBuf::from(raw)
        }
    }

    pub fn display_path(&self, path: &Path) -> String {
        if path == self.home {
            return "~".to_string();
        }
        if let Ok(rel) = path.strip_prefix(&self.home) {
            return format!("~/{}", rel.display());
        }
        path.display().to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn expand_tilde_resolves_home_and_subpaths() {
        let paths = SystemPaths::from_root(Path::new("/tmp/fake-root"));
        assert_eq!(
            paths.expand_tilde("~"),
            PathBuf::from("/tmp/fake-root/home")
        );
        assert_eq!(
            paths.expand_tilde("~/.config/discord"),
            PathBuf::from("/tmp/fake-root/home/.config/discord")
        );
        assert_eq!(
            paths.expand_tilde("/opt/discord"),
            PathBuf::from("/opt/discord")
        );
    }

    #[test]
    fn display_path_abbreviates_home_prefix_only_at_boundary() {
        let paths = SystemPaths::from_root(Path::new("/tmp/fake-root"));
        assert_eq!(
            paths.display_path(Path::new("/tmp/fake-root/home/.cache/discord")),
            "~/.cache/discord"
        );
        assert_eq!(paths.display_path(Path::new("/tmp/fake-root/home")), "~");
        assert_eq!(
            paths.display_path(Path::new("/tmp/fake-root/home2/other")),
            "/tmp/fake-root/home2/other"
        );
    }

    #[test]
    fn backup_dir_lives_under_data_smfl() {
        let paths = SystemPaths::from_root(Path::new("/tmp/fake-root"));
        assert_eq!(
            paths.backup_dir(),
            PathBuf::from("/tmp/fake-root/home/.local/share/smfl/backups")
        );
        assert_eq!(
            paths.legacy_backup_dir(),
            PathBuf::from("/tmp/fake-root/home/.cache/smfl/backups")
        );
    }

    #[test]
    fn from_lookup_honors_xdg_and_requires_home() {
        let err = SystemPaths::from_lookup(|_| None).unwrap_err();
        assert!(matches!(err, SmflError::Environment(_)));

        let env = HashMap::from([
            ("HOME", "/tmp/h"),
            ("XDG_CONFIG_HOME", "/tmp/cfg"),
            ("XDG_CACHE_HOME", ""),
            ("PATH", "/tmp/bin:/usr/bin"),
        ]);
        let paths = SystemPaths::from_lookup(|k| env.get(k).map(OsString::from)).unwrap();
        assert_eq!(paths.home, PathBuf::from("/tmp/h"));
        assert_eq!(paths.config_dir, PathBuf::from("/tmp/cfg"));
        assert_eq!(paths.cache_dir, PathBuf::from("/tmp/h/.cache"));
        assert_eq!(
            paths.path_dirs,
            vec![PathBuf::from("/tmp/bin"), PathBuf::from("/usr/bin")]
        );
    }

    #[test]
    fn from_lookup_ignores_relative_xdg_paths_per_spec() {
        let env = HashMap::from([
            ("HOME", "/tmp/h"),
            ("XDG_CONFIG_HOME", "relative/cfg"),
            ("XDG_DATA_HOME", "./rel/data"),
        ]);
        let paths = SystemPaths::from_lookup(|k| env.get(k).map(OsString::from)).unwrap();
        assert_eq!(paths.config_dir, PathBuf::from("/tmp/h/.config"));
        assert_eq!(paths.data_dir, PathBuf::from("/tmp/h/.local/share"));
    }

    #[test]
    fn from_lookup_expands_and_validates_smfl_config() {
        let env_tilde = HashMap::from([("HOME", "/tmp/h"), ("SMFL_CONFIG", "~/custom/smfl.toml")]);
        let paths = SystemPaths::from_lookup(|k| env_tilde.get(k).map(OsString::from)).unwrap();
        assert_eq!(
            paths.custom_config_file,
            Some(PathBuf::from("/tmp/h/custom/smfl.toml"))
        );

        for bad in ["rel/config.toml", "~", "~/../etc/passwd", "   "] {
            let env_bad = HashMap::from([("HOME", "/tmp/h"), ("SMFL_CONFIG", bad)]);
            assert!(
                SystemPaths::from_lookup(|k| env_bad.get(k).map(OsString::from)).is_err(),
                "expected SMFL_CONFIG='{bad}' to be rejected"
            );
        }
    }
}
