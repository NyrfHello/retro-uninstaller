use std::path::{Path, PathBuf};

use crate::error::Result;
use crate::paths::SystemPaths;
use crate::pkgmanager::{CommandRunner, InstalledPackage, PackageManager};
use crate::safety::SafetyGuard;

pub struct StandaloneManager;

pub(crate) fn search_dirs(paths: &SystemPaths) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    for dir in [
        paths.home.join(".local/bin"),
        paths.home.join("bin"),
        paths.home.join("Applications"),
        paths.system_opt.clone(),
        paths.system_local_bin.clone(),
    ] {
        if dir != paths.home && !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    dirs
}

fn is_executable_binary(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        (meta.permissions().mode() & 0o111) != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// Equivalent to `which -a <query>` across `$PATH` and standard local binary folders.
pub fn find_path_executables(query: &str, paths: &SystemPaths) -> Vec<PathBuf> {
    let q_trimmed = query.trim();
    if q_trimmed.is_empty() {
        return Vec::new();
    }
    let mut dirs = Vec::new();
    for dir in paths.path_dirs.iter().cloned().chain([
        paths.home.join(".local/bin"),
        paths.home.join("bin"),
        paths.system_local_bin.clone(),
    ]) {
        if dir != paths.home && !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    let mut hits = Vec::new();
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.eq_ignore_ascii_case(q_trimmed) {
                let path = entry.path();
                if is_executable_binary(&path) && !hits.contains(&path) {
                    hits.push(path);
                }
            }
        }
    }
    hits
}

pub(crate) fn normalized_standalone_base(entry_name: &str) -> String {
    let lower = entry_name.to_ascii_lowercase();
    let no_ext = lower.strip_suffix(".appimage").unwrap_or(&lower);
    for (idx, _) in no_ext.match_indices('-') {
        let prefix = &no_ext[..idx];
        let rest = &no_ext[idx + 1..];
        if !prefix.is_empty() && rest.chars().next().is_some_and(|c| c.is_ascii_digit()) {
            return prefix.to_string();
        }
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

fn is_standalone_candidate(path: &Path, dir_allows_bundle_dir: bool) -> bool {
    let Ok(link_meta) = std::fs::symlink_metadata(path) else {
        return false;
    };
    if link_meta.file_type().is_symlink() {
        return std::fs::metadata(path).is_ok_and(|m| m.is_file());
    }
    if link_meta.is_dir() {
        return dir_allows_bundle_dir;
    }
    if path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("appimage"))
    {
        return link_meta.is_file();
    }
    is_executable_binary(path)
}

#[derive(Default)]
pub(crate) struct StandaloneIndex {
    candidates: Vec<(String, PathBuf)>,
    all_names: Vec<String>,
}

impl StandaloneIndex {
    pub(crate) fn build(paths: &SystemPaths) -> Self {
        let mut index = Self::default();
        for dir in search_dirs(paths) {
            let dir_allows_bundle_dir =
                dir == paths.home.join("Applications") || dir == paths.system_opt;
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                let path = entry.path();
                index.all_names.push(name.clone());
                if is_standalone_candidate(&path, dir_allows_bundle_dir) {
                    index.candidates.push((name, path));
                }
            }
        }
        let downloads = paths.home.join("Downloads");
        if let Ok(entries) = std::fs::read_dir(&downloads) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.to_ascii_lowercase().ends_with(".appimage") {
                    index.all_names.push(name.clone());
                    let path = entry.path();
                    if is_standalone_candidate(&path, false) {
                        index.candidates.push((name, path));
                    }
                }
            }
        }
        index
    }

    pub(crate) fn find_package(&self, query: &str) -> Option<InstalledPackage> {
        let q_lower = query.to_ascii_lowercase();
        let mut matched: Vec<PathBuf> = self
            .candidates
            .iter()
            .filter(|(name, _)| matches_standalone_name(name, &q_lower))
            .map(|(_, p)| p.clone())
            .collect();
        if matched.is_empty() {
            return None;
        }
        matched.sort();
        matched.dedup();
        Some(InstalledPackage {
            manager: "standalone",
            canonical_id: normalized_standalone_base(query),
            display_name: format!("{query} ({} standalone binary/dir)", matched.len()),
            extra_identifiers: vec![query.to_string()],
            uninstall_cmd: Vec::new(),
            standalone_paths: matched,
            installed_size_bytes: 0,
        })
    }

    pub(crate) fn installed_stems(&self) -> Vec<String> {
        self.all_names
            .iter()
            .flat_map(|name| normalized_standalone_stems(name))
            .collect()
    }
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
        StandaloneIndex::build(paths).find_package(query)
    }

    fn list_installed_names(
        &self,
        _runner: &dyn CommandRunner,
        paths: &SystemPaths,
    ) -> Vec<String> {
        StandaloneIndex::build(paths).installed_stems()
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
