use std::collections::BTreeSet;
use std::path::PathBuf;

use crate::pkgmanager::{InstalledPackage, reverse_dns_app_token};

use super::references::ConfigReference;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ArtifactCategory {
    Config,
    Data,
    Cache,
    Sandbox,
    Desktop,
    Systemd,
    System,
    Dotfile,
    Binary,
    Symlink,
}

impl ArtifactCategory {
    pub fn label(self) -> &'static str {
        match self {
            Self::Config => "CONFIG",
            Self::Data => "DATA",
            Self::Cache => "CACHE",
            Self::Sandbox => "SANDBOX",
            Self::Desktop => "DESKTOP",
            Self::Systemd => "SYSTEMD",
            Self::System => "SYSTEM",
            Self::Dotfile => "DOTFILE",
            Self::Binary => "BINARY",
            Self::Symlink => "SYMLINK",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Artifact {
    pub category: ArtifactCategory,
    pub path: PathBuf,
    pub size_bytes: u64,
    pub reason: String,
}

#[derive(Debug, Clone)]
pub struct ScanQuery {
    pub primary: String,
    pub terms: Vec<String>,
}

impl ScanQuery {
    pub fn from_packages(primary: &str, packages: &[InstalledPackage]) -> Self {
        let mut terms = BTreeSet::new();
        Self::push_term(&mut terms, primary);
        for pkg in packages {
            Self::push_term(&mut terms, &pkg.canonical_id);
            for extra in &pkg.extra_identifiers {
                Self::push_term(&mut terms, extra);
            }
        }
        Self {
            primary: primary.to_string(),
            terms: terms.into_iter().collect(),
        }
    }

    fn push_term(set: &mut BTreeSet<String>, raw: &str) {
        let lower = raw.trim().to_ascii_lowercase();
        if lower.is_empty() {
            return;
        }
        set.insert(lower.clone());
        if let Some(tok) = reverse_dns_app_token(&lower) {
            set.insert(tok.to_string());
        }
    }

    pub fn matches_name(&self, candidate: &str) -> bool {
        let mut norm = candidate.trim().to_ascii_lowercase();
        if norm.is_empty() {
            return false;
        }
        for ext in [
            ".desktop",
            ".service",
            ".timer",
            ".socket",
            ".target",
            ".appimage",
        ] {
            if let Some(stripped) = norm.strip_suffix(ext) {
                norm = stripped.to_string();
                break;
            }
        }

        let rdns_tok = reverse_dns_app_token(&norm);
        let norm_collapsed: String = norm.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
        for term in &self.terms {
            if norm == *term || rdns_tok == Some(term.as_str()) {
                return true;
            }
            if (term.contains([' ', '-', '_']) || norm.contains([' ', '-', '_']))
                && !crate::pkgmanager::is_generic_launcher_exec(&norm_collapsed)
            {
                let term_collapsed: String =
                    term.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
                if term_collapsed.len() >= 4 && norm_collapsed == term_collapsed {
                    return true;
                }
            }
            if term.len() >= 4 {
                for tail in ["desktop", "app", "client", "gui", "linux"] {
                    if norm.len() == term.len() + tail.len()
                        && norm.starts_with(term.as_str())
                        && norm.ends_with(tail)
                    {
                        return true;
                    }
                }
            }
            const GENERIC_PREFIX_TERMS: &[&str] = &[
                "gnome",
                "kde",
                "plasma",
                "xfce",
                "lxqt",
                "mate",
                "cinnamon",
                "freedesktop",
                "gtk",
                "qt",
                "qt5",
                "qt6",
                "gnu",
                "linux",
                "xdg",
                "system",
                "python",
                "node",
                "git",
                "obs",
                "org",
                "com",
                "net",
                "app",
            ];
            const SAFE_COMPONENT_SUFFIXES: &[&str] = &[
                "bin",
                "git",
                "hg",
                "svn",
                "nightly",
                "stable",
                "unstable",
                "snapshot",
                "beta",
                "dev",
                "canary",
                "esr",
                "appimage",
                "desktop",
                "app",
                "client",
                "gui",
                "cli",
                "tray",
                "custom",
                "rpc",
                "daemon",
                "helper",
                "agent",
                "service",
                "autostart",
                "browser",
                "qt",
                "qt5",
                "qt6",
                "gtk",
            ];
            for sep in ['-', '_', '.'] {
                let prefix = format!("{term}{sep}");
                if let Some(rest) = norm.strip_prefix(&prefix) {
                    let is_version_rest = (sep != '.' || rest.starts_with('v'))
                        && (rest.chars().next().is_some_and(|c| c.is_ascii_digit())
                            || (rest.starts_with('v')
                                && rest[1..].chars().next().is_some_and(|c| c.is_ascii_digit())));
                    let is_safe_component = SAFE_COMPONENT_SUFFIXES.iter().any(|suf| {
                        rest == *suf
                            || rest.starts_with(&format!("{suf}-"))
                            || rest.starts_with(&format!("{suf}_"))
                            || rest.starts_with(&format!("{suf}."))
                    });
                    let is_specific_long_term =
                        term.len() >= 5 && !GENERIC_PREFIX_TERMS.contains(&term.as_str());
                    if is_version_rest || is_safe_component || is_specific_long_term {
                        return true;
                    }
                }
            }
        }
        false
    }
}

#[derive(Debug, Clone, Default)]
pub struct ScanResult {
    pub artifacts: Vec<Artifact>,
    pub skipped_protected: Vec<(PathBuf, String)>,
    pub total_bytes: u64,
}

#[derive(Debug, Clone, Default)]
pub struct SystemHealthScan {
    pub orphan_residuals: Vec<Artifact>,
    pub broken_desktops: Vec<Artifact>,
    pub broken_systemd: Vec<Artifact>,
    pub broken_mimeapps: Vec<ConfigReference>,
    pub dead_symlinks: Vec<Artifact>,
    pub manager_orphans: Vec<(String, String)>,
    pub failed_managers: Vec<String>,
}
