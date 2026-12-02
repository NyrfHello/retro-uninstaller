use std::path::{Path, PathBuf};

use crate::error::Result;
use crate::paths::SystemPaths;
use crate::pkgmanager::{CommandRunner, InstalledPackage, PackageManager};
use crate::safety::SafetyGuard;

pub struct StandaloneManager;

pub(crate) fn search_dirs(paths: &SystemPaths) -> Vec<PathBuf> {
    vec![
        paths.home.join(".local/bin"),
        paths.home.join("Applications"),
        paths.system_opt.clone(),
        paths.system_local_bin.clone(),
    ]
}

pub(crate) fn normalized_standalone_base(entry_name: &str) -> String {
    let lower = entry_name.to_ascii_lowercase();
    let no_ext = lower.strip_suffix(".appimage").unwrap_or(&lower);
    if let Some((prefix, rest)) = no_ext.split_once('-')
        && !prefix.is_empty()
        && rest.chars().next().is_some_and(|c| c.is_ascii_digit())
    {
        return prefix.to_string();
    }
    no_ext.to_string()
}

pub(crate) fn normalized_standalone_stems(entry_name: &str) -> Vec<String> {
    let lower = entry_name.to_ascii_lowercase();
    let mut stems = vec![lower.clone()];
    let no_ext = lower.strip_suffix(".appimage").unwrap_or(&lower);
    if no_ext != lower {
        stems.push(no_ext.to_string());
    }
    let base = normalized_standalone_base(entry_name);
    if !stems.contains(&base) {
        stems.push(base);
    }
    stems
}

fn matches_standalone_name(entry_name: &str, query_lower: &str) -> bool {
    let lower = entry_name.to_ascii_lowercase();
    if lower == query_lower {
        return true;
    }
    let stem = lower.strip_suffix(".appimage").unwrap_or(&lower);
    stem == query_lower
        || stem.starts_with(&format!("{query_lower}-"))
        || stem.starts_with(&format!("{query_lower}."))
        || stem.starts_with(&format!("{query_lower}_"))
}

fn is_standalone_candidate(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok()
}

impl PackageManager for StandaloneManager {
    fn name(&self) -> &'static str {
        "standalone"
    }

    fn is_available(&self, _runner: &dyn CommandRunner) -> bool {
        true
    }

    fn find_package(
        &self,
        query: &str,
        _runner: &dyn CommandRunner,
        paths: &SystemPaths,
    ) -> Option<InstalledPackage> {
        let q_lower = query.to_ascii_lowercase();
        let mut matched = Vec::new();

        for dir in search_dirs(paths) {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                let path = entry.path();
                if matches_standalone_name(&name, &q_lower) && is_standalone_candidate(&path) {
                    matched.push(path);
                }
            }
        }

        if matched.is_empty() {
            return None;
        }
        matched.sort();
        matched.dedup();

        Some(InstalledPackage {
            manager: self.name(),
            canonical_id: normalized_standalone_base(query),
            display_name: format!("{query} ({} standalone binary/dir)", matched.len()),
            extra_identifiers: vec![query.to_string()],
            uninstall_cmd: Vec::new(),
            standalone_paths: matched,
        })
    }

    fn list_installed_names(
        &self,
        _runner: &dyn CommandRunner,
        paths: &SystemPaths,
    ) -> Vec<String> {
        let mut out = Vec::new();
        for dir in search_dirs(paths) {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                out.extend(normalized_standalone_stems(&name));
            }
        }
        out
    }

    fn uninstall(
        &self,
        pkg: &InstalledPackage,
        _runner: &dyn CommandRunner,
        guard: &SafetyGuard,
        dry_run: bool,
    ) -> Result<String> {
        let mut summary = Vec::new();
        for path in &pkg.standalone_paths {
            guard.check_deletable(path)?;
            if dry_run {
                summary.push(format!("Would remove {}", path.display()));
            } else {
                guard.safe_remove(path)?;
                summary.push(format!("Removed {}", path.display()));
            }
        }
        Ok(summary.join("; "))
    }
}
