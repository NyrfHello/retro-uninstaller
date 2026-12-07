use std::ffi::OsString;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Component, Path, PathBuf};

use crate::config::Config;
use crate::error::{Result, RetroError};
use crate::paths::SystemPaths;

#[derive(Debug, Clone)]
pub struct SafetyGuard {
    protected_roots_only: Vec<PathBuf>,
    protected_subtrees: Vec<PathBuf>,
}

const CRITICAL_ETC_ENTRIES: &[&str] = &[
    "fstab",
    "passwd",
    "shadow",
    "group",
    "gshadow",
    "sudoers",
    "sudoers.d",
    "pam.d",
    "ssh",
    "systemd",
    "pacman.d",
    "pacman.conf",
    "apt",
    "dnf",
    "zypp",
    "ssl",
    "ca-certificates",
    "ld.so.preload",
    "cron.d",
    "default",
    "NetworkManager",
];

const CRITICAL_VAR_ENTRIES: &[&str] = &[
    "lib/pacman",
    "lib/dpkg",
    "lib/apt",
    "lib/rpm",
    "lib/systemd",
    "lib/flatpak",
    "lib/snapd",
];

impl SafetyGuard {
    pub fn new(paths: &SystemPaths, config: &Config) -> Self {
        let mut roots = vec![
            PathBuf::from("/"),
            PathBuf::from("/etc"),
            PathBuf::from("/var"),
            PathBuf::from("/opt"),
            PathBuf::from("/usr"),
            PathBuf::from("/usr/local"),
            PathBuf::from("/home"),
            PathBuf::from("/root"),
            PathBuf::from("/tmp"),
            paths.system_etc.clone(),
            paths.system_var.clone(),
            paths.system_opt.clone(),
            paths.system_usr_share.clone(),
            paths.system_local_bin.clone(),
        ];

        let mut subtrees = vec![
            PathBuf::from("/bin"),
            PathBuf::from("/sbin"),
            PathBuf::from("/boot"),
            PathBuf::from("/dev"),
            PathBuf::from("/lib"),
            PathBuf::from("/lib64"),
            PathBuf::from("/proc"),
            PathBuf::from("/sys"),
            PathBuf::from("/run"),
            PathBuf::from("/usr/bin"),
            PathBuf::from("/usr/sbin"),
            PathBuf::from("/usr/lib"),
            PathBuf::from("/usr/lib64"),
        ];

        for rel in CRITICAL_ETC_ENTRIES {
            subtrees.push(Path::new("/etc").join(rel));
            subtrees.push(paths.system_etc.join(rel));
        }
        for rel in CRITICAL_VAR_ENTRIES {
            subtrees.push(Path::new("/var").join(rel));
            subtrees.push(paths.system_var.join(rel));
        }

        for custom in &config.safelist.protected {
            let expanded = paths.expand_tilde(custom);
            subtrees.push(expanded);
        }

        let protected_roots_only = dedup_resolved(roots.drain(..));
        let protected_subtrees = dedup_resolved(subtrees.drain(..));

        Self {
            protected_roots_only,
            protected_subtrees,
        }
    }

    pub fn validate_package_query(query: &str) -> Result<&str> {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return Err(RetroError::InvalidTarget(
                "package name cannot be empty".into(),
            ));
        }
        if trimmed == "."
            || trimmed == ".."
            || trimmed.starts_with('-')
            || trimmed.contains('/')
            || trimmed.contains('\\')
            || trimmed.contains('\0')
            || trimmed.contains('*')
            || trimmed.contains('?')
            || trimmed.contains('[')
            || trimmed.contains(']')
        {
            return Err(RetroError::InvalidTarget(format!(
                "unsafe or invalid package query '{query}'"
            )));
        }
        Ok(trimmed)
    }

    pub fn check_deletable(&self, path: &Path) -> Result<()> {
        self.check_path_allowed(path, "deletion")
    }

    pub fn check_restorable(&self, path: &Path) -> Result<()> {
        self.check_path_allowed(path, "restore")
    }

    pub fn check_symlink_target(&self, link_path: &Path, target: &Path) -> Result<()> {
        let candidate = if target.is_absolute() {
            target.to_path_buf()
        } else {
            link_path
                .parent()
                .map(|p| p.join(target))
                .unwrap_or_else(|| target.to_path_buf())
        };
        let norm = normalize_lexical(&candidate).ok_or_else(|| RetroError::SafetyViolation {
            path: link_path.to_path_buf(),
            reason: "symlink target resolves outside root or cannot be normalized".into(),
        })?;
        let canon = resolve_parent_canonical(&norm);
        for check in [&norm, &canon] {
            for root in &self.protected_roots_only {
                if check == root {
                    return Err(RetroError::SafetyViolation {
                        path: link_path.to_path_buf(),
                        reason: format!(
                            "symlink target resolves to protected root {}",
                            root.display()
                        ),
                    });
                }
            }
            for subtree in &self.protected_subtrees {
                if check == subtree || check.starts_with(subtree) {
                    return Err(RetroError::SafetyViolation {
                        path: link_path.to_path_buf(),
                        reason: format!(
                            "symlink target resolves inside protected location {}",
                            subtree.display()
                        ),
                    });
                }
            }
        }
        Ok(())
    }

    pub fn safe_remove(&self, path: &Path) -> Result<()> {
        self.check_deletable(path)?;
        let meta = match std::fs::symlink_metadata(path) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(RetroError::Io(e)),
        };

        if meta.file_type().is_symlink() || !meta.is_dir() {
            std::fs::remove_file(path)?;
        } else {
            std::fs::remove_dir_all(path)?;
        }
        Ok(())
    }

    fn check_path_allowed(&self, path: &Path, action: &str) -> Result<()> {
        let raw_str = path.to_string_lossy();
        if raw_str.is_empty() || raw_str.contains('\0') {
            return Err(RetroError::SafetyViolation {
                path: path.to_path_buf(),
                reason: format!("invalid empty or null-containing path for {action}"),
            });
        }
        if !path.is_absolute() {
            return Err(RetroError::SafetyViolation {
                path: path.to_path_buf(),
                reason: format!("path must be absolute for {action}"),
            });
        }
        if path.components().any(|c| matches!(c, Component::ParentDir)) {
            return Err(RetroError::SafetyViolation {
                path: path.to_path_buf(),
                reason: format!("parent traversal ('..') is forbidden for {action}"),
            });
        }

        let lexical = normalize_lexical(path).ok_or_else(|| RetroError::SafetyViolation {
            path: path.to_path_buf(),
            reason: "failed to normalize path".into(),
        })?;
        let ancestor_resolved = resolve_parent_canonical(&lexical);

        for candidate in [&lexical, &ancestor_resolved] {
            for root in &self.protected_roots_only {
                if candidate == root || root.starts_with(candidate) {
                    return Err(RetroError::SafetyViolation {
                        path: path.to_path_buf(),
                        reason: format!(
                            "cannot modify protected root or ancestor of {}",
                            root.display()
                        ),
                    });
                }
            }

            for subtree in &self.protected_subtrees {
                if candidate == subtree
                    || candidate.starts_with(subtree)
                    || subtree.starts_with(candidate)
                {
                    return Err(RetroError::SafetyViolation {
                        path: path.to_path_buf(),
                        reason: format!(
                            "path falls inside protected location {}",
                            subtree.display()
                        ),
                    });
                }
            }
        }

        Ok(())
    }
}

/// Atomically writes `bytes` to `dest`, refusing symlinks and creating a unique sibling temp file.
pub fn write_atomic_non_symlink(
    dest: &Path,
    bytes: &[u8],
    existing_mode: Option<u32>,
) -> Result<()> {
    if std::fs::symlink_metadata(dest).is_ok_and(|m| m.file_type().is_symlink()) {
        return Err(RetroError::SafetyViolation {
            path: dest.to_path_buf(),
            reason: format!("refusing to overwrite symlink {}", dest.display()),
        });
    }
    let parent = dest.parent().ok_or_else(|| {
        RetroError::Backup(format!("invalid destination parent: {}", dest.display()))
    })?;
    let base_name = dest
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("retro-tmp");
    let pid = std::process::id();

    let mut tmp_file = None;
    let mut tmp_path = PathBuf::new();
    for attempt in 0..32u32 {
        let candidate = parent.join(format!(".{base_name}.retro-tmp.{pid}.{attempt}"));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(f) => {
                tmp_path = candidate;
                tmp_file = Some(f);
                break;
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(RetroError::Io(e)),
        }
    }
    let mut file = tmp_file
        .ok_or_else(|| RetroError::Backup("failed creating unique temp file for rewrite".into()))?;
    if let Err(err) = file.write_all(bytes).and_then(|()| file.sync_all()) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(RetroError::Io(err));
    }
    drop(file);

    #[cfg(unix)]
    if let Some(mode) = existing_mode {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&tmp_path, std::fs::Permissions::from_mode(mode & 0o777));
    }
    #[cfg(not(unix))]
    let _ = existing_mode;

    if std::fs::symlink_metadata(dest).is_ok_and(|m| m.file_type().is_symlink()) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(RetroError::SafetyViolation {
            path: dest.to_path_buf(),
            reason: format!(
                "destination became a symlink during write: {}",
                dest.display()
            ),
        });
    }
    std::fs::rename(&tmp_path, dest)?;
    Ok(())
}

pub fn normalize_lexical(path: &Path) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    let mut is_rooted = false;
    for comp in path.components() {
        match comp {
            Component::RootDir => {
                out.push("/");
                is_rooted = true;
            }
            Component::Prefix(p) => {
                out.push(p.as_os_str());
                is_rooted = true;
            }
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() && !is_rooted {
                    return None;
                }
            }
            Component::Normal(s) => out.push(s),
        }
    }
    Some(out)
}

fn resolve_existing_prefix(path: &Path) -> PathBuf {
    let mut tail: Vec<OsString> = Vec::new();
    let mut cursor = path;
    loop {
        if let Ok(canon) = std::fs::canonicalize(cursor) {
            let mut out = canon;
            for seg in tail.iter().rev() {
                out.push(seg);
            }
            return out;
        }
        match (cursor.parent(), cursor.file_name()) {
            (Some(parent), Some(name)) => {
                tail.push(name.to_os_string());
                cursor = parent;
            }
            _ => return path.to_path_buf(),
        }
    }
}

fn resolve_parent_canonical(path: &Path) -> PathBuf {
    match (path.parent(), path.file_name()) {
        (Some(parent), Some(name)) => resolve_existing_prefix(parent).join(name),
        _ => resolve_existing_prefix(path),
    }
}

fn dedup_resolved(paths: impl Iterator<Item = PathBuf>) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for raw in paths {
        let lex = normalize_lexical(&raw).unwrap_or(raw);
        let canon = resolve_existing_prefix(&lex);
        if !out.contains(&lex) {
            out.push(lex);
        }
        if !out.contains(&canon) {
            out.push(canon);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    use tempfile::TempDir;

    fn make_guard(root: &Path) -> (SystemPaths, SafetyGuard) {
        let paths = SystemPaths::from_root(root);
        std::fs::create_dir_all(&paths.config_dir).unwrap();
        std::fs::create_dir_all(&paths.data_dir).unwrap();
        std::fs::create_dir_all(&paths.cache_dir).unwrap();
        let cfg = Config::default();
        let guard = SafetyGuard::new(&paths, &cfg);
        (paths, guard)
    }

    #[test]
    fn blocks_critical_system_roots_and_system_subtrees() {
        let dir = TempDir::new().unwrap();
        let (paths, guard) = make_guard(dir.path());

        let blocked = [
            PathBuf::from("/"),
            PathBuf::from("/home"),
            PathBuf::from("/root"),
            PathBuf::from("/tmp"),
            PathBuf::from("/bin"),
            PathBuf::from("/usr/bin/bash"),
            PathBuf::from("/etc"),
            PathBuf::from("/etc/shadow"),
            PathBuf::from("/etc/fstab"),
            PathBuf::from("/etc/pam.d/system-auth"),
            PathBuf::from("/etc/pacman.d/mirrorlist"),
            PathBuf::from("/var/lib/pacman/local"),
            paths.system_etc.clone(),
            paths.system_etc.join("ssh"),
            paths.system_var.clone(),
            paths.system_var.join("lib/pacman/local"),
        ];

        for path in blocked {
            assert!(
                guard.check_deletable(&path).is_err(),
                "expected {:?} to be blocked",
                path
            );
        }
    }

    #[test]
    fn allows_everything_under_or_in_home_by_default() {
        let dir = TempDir::new().unwrap();
        let (paths, guard) = make_guard(dir.path());

        let allowed = [
            paths.home.clone(),
            paths.config_dir.clone(),
            paths.data_dir.clone(),
            paths.cache_dir.clone(),
            paths.state_dir.clone(),
            paths.home.join(".local"),
            paths.home.join(".local/bin"),
            paths.home.join(".var"),
            paths.home.join(".var/app"),
            paths.home.join("snap"),
            paths.data_dir.join("applications"),
            paths.data_dir.join("icons"),
            paths.config_dir.join("systemd"),
            paths.config_dir.join("systemd/user"),
            paths.data_dir.join("systemd"),
            paths.data_dir.join("systemd/user"),
            paths.data_dir.join("flatpak/repo"),
            paths.data_dir.join("keyrings"),
            paths.config_dir.join("autostart/app.desktop"),
            paths.cache_dir.join("retro-uninstaller"),
            paths.cache_dir.join("retro-uninstaller/backups/x.tar.gz"),
            paths.config_dir.join("retro-uninstaller"),
            paths.home.join(".ssh"),
            paths.home.join(".ssh/id_ed25519"),
            paths.home.join(".gnupg"),
            paths.home.join(".pki"),
            paths.home.join(".password-store"),
            paths.home.join(".bashrc"),
            paths.home.join(".zshrc"),
            paths.home.join(".gitconfig"),
            paths.home.join("Downloads"),
            paths.home.join("Downloads/sample.dat"),
            paths.home.join("Music"),
            paths.home.join("Pictures"),
            paths.home.join("Videos"),
            paths.home.join("Documents"),
            paths.home.join("Desktop"),
            paths.home.join("Public"),
            paths.home.join("Templates"),
        ];

        for path in allowed {
            assert!(
                guard.check_deletable(&path).is_ok(),
                "expected {:?} to be allowed",
                path
            );
            assert!(
                guard.check_restorable(&path).is_ok(),
                "expected {:?} to be restorable",
                path
            );
        }
    }

    #[test]
    fn allows_app_residuals_inside_xdg_and_etc() {
        let dir = TempDir::new().unwrap();
        let (paths, guard) = make_guard(dir.path());

        let allowed = [
            paths.config_dir.join("discord"),
            paths.cache_dir.join("discord"),
            paths.data_dir.join("lutris"),
            paths.system_etc.join("discord"),
            paths.home.join(".var/app/com.discordapp.Discord"),
        ];

        for path in allowed {
            assert!(
                guard.check_deletable(&path).is_ok(),
                "expected {:?} to be allowed",
                path
            );
        }
    }

    #[test]
    fn blocks_parent_traversal_and_symlink_escape_into_protected_dir() {
        let dir = TempDir::new().unwrap();
        let (paths, guard) = make_guard(dir.path());

        let protected_dir = paths.system_etc.join("ssh");
        std::fs::create_dir_all(&protected_dir).unwrap();
        let secret = protected_dir.join("sshd_config");
        std::fs::write(&secret, "keep me").unwrap();

        let escape_link = paths.config_dir.join("evil-app");
        symlink(&protected_dir, &escape_link).unwrap();

        let via_symlink = escape_link.join("sshd_config");
        assert!(guard.check_deletable(&via_symlink).is_err());

        let traversal = paths.config_dir.join("../../etc/ssh/sshd_config");
        assert!(guard.check_deletable(&traversal).is_err());
        assert!(secret.exists());
    }

    #[test]
    fn safe_remove_unlinks_symlink_without_deleting_target_dir() {
        let dir = TempDir::new().unwrap();
        let (paths, guard) = make_guard(dir.path());

        let protected_dir = paths.system_etc.join("ssh");
        std::fs::create_dir_all(&protected_dir).unwrap();
        let keep = protected_dir.join("keep.txt");
        std::fs::write(&keep, "important").unwrap();

        let link = paths.config_dir.join("app-link");
        symlink(&protected_dir, &link).unwrap();

        guard.safe_remove(&link).unwrap();
        assert!(!link.exists());
        assert!(keep.exists());
    }

    #[test]
    fn validates_package_queries_against_empty_globs_and_paths() {
        assert!(SafetyGuard::validate_package_query("discord").is_ok());
        assert!(SafetyGuard::validate_package_query("com.discordapp.Discord").is_ok());
        for bad in [
            "", "   ", ".", "..", "-V", "-rf", "*", "foo/bar", "foo*", "a\0b",
        ] {
            assert!(
                SafetyGuard::validate_package_query(bad).is_err(),
                "expected query {:?} to fail",
                bad
            );
        }
    }

    #[test]
    fn check_symlink_target_blocks_over_escaped_relative_and_root_paths() {
        let dir = TempDir::new().unwrap();
        let (paths, guard) = make_guard(dir.path());
        let link_path = paths.config_dir.join("app/evil");

        assert!(
            guard
                .check_symlink_target(
                    &link_path,
                    Path::new("../../../../../../../../../etc/shadow")
                )
                .is_err()
        );
        assert!(
            guard
                .check_symlink_target(&link_path, Path::new("/../etc/ssh"))
                .is_err()
        );
        assert!(
            guard
                .check_symlink_target(&link_path, Path::new("/etc"))
                .is_err()
        );
        assert!(
            guard
                .check_symlink_target(&link_path, Path::new("../other/settings.json"))
                .is_ok()
        );
    }

    #[test]
    fn enforces_custom_safelist_entries_from_config() {
        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let mut cfg = Config::default();
        cfg.safelist.protected.push("~/.config/my-precious".into());
        let guard = SafetyGuard::new(&paths, &cfg);

        assert!(
            guard
                .check_deletable(&paths.config_dir.join("my-precious"))
                .is_err()
        );
        assert!(
            guard
                .check_deletable(&paths.config_dir.join("my-precious/sub"))
                .is_err()
        );
        assert!(
            guard
                .check_deletable(&paths.config_dir.join("discord"))
                .is_ok()
        );
    }

    #[test]
    fn check_restorable_allows_app_config_and_blocks_passwd() {
        let dir = TempDir::new().unwrap();
        let (paths, guard) = make_guard(dir.path());
        assert!(
            guard
                .check_restorable(&paths.config_dir.join("discord/settings.json"))
                .is_ok()
        );
        assert!(guard.check_restorable(Path::new("/etc/passwd")).is_err());
        assert!(guard.check_restorable(Path::new("relative/path")).is_err());
    }
}
