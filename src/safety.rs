use std::path::{Component, Path, PathBuf};

mod fs_ops;

use fs_ops::{dedup_resolved, resolve_parent_canonical};
pub use fs_ops::{normalize_lexical, write_atomic_non_symlink};

use crate::config::Config;
use crate::error::{Result, SmflError};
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
            return Err(SmflError::InvalidTarget(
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
            return Err(SmflError::InvalidTarget(format!(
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
        let norm = normalize_lexical(&candidate).ok_or_else(|| SmflError::SafetyViolation {
            path: link_path.to_path_buf(),
            reason: "symlink target resolves outside root or cannot be normalized".into(),
        })?;
        let canon = resolve_parent_canonical(&norm);
        for check in [&norm, &canon] {
            for root in &self.protected_roots_only {
                if check == root {
                    return Err(SmflError::SafetyViolation {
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
                    return Err(SmflError::SafetyViolation {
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
            Err(e) => return Err(SmflError::Io(e)),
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
            return Err(SmflError::SafetyViolation {
                path: path.to_path_buf(),
                reason: format!("invalid empty or null-containing path for {action}"),
            });
        }
        if !path.is_absolute() {
            return Err(SmflError::SafetyViolation {
                path: path.to_path_buf(),
                reason: format!("path must be absolute for {action}"),
            });
        }
        if path.components().any(|c| matches!(c, Component::ParentDir)) {
            return Err(SmflError::SafetyViolation {
                path: path.to_path_buf(),
                reason: format!("parent traversal ('..') is forbidden for {action}"),
            });
        }

        let lexical = normalize_lexical(path).ok_or_else(|| SmflError::SafetyViolation {
            path: path.to_path_buf(),
            reason: "failed to normalize path".into(),
        })?;
        let ancestor_resolved = resolve_parent_canonical(&lexical);

        for candidate in [&lexical, &ancestor_resolved] {
            for root in &self.protected_roots_only {
                if candidate == root || root.starts_with(candidate) {
                    return Err(SmflError::SafetyViolation {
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
                    return Err(SmflError::SafetyViolation {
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

#[cfg(test)]
mod tests;
