pub mod desktop;
mod query;
pub mod references;
pub mod reverse;
pub mod sandbox;
pub mod system;
pub mod systemd;
pub mod xdg;

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::config::Config;
use crate::disktree::size::path_size;
use crate::error::Result;
use crate::paths::SystemPaths;
use crate::pkgmanager::{CommandRunner, collect_installed_inventory, collect_manager_orphans};
use crate::safety::SafetyGuard;

pub use query::{Artifact, ArtifactCategory, ScanQuery, ScanResult, SystemHealthScan};

pub(crate) struct ScanCollector<'a> {
    guard: &'a SafetyGuard,
    seen: BTreeSet<PathBuf>,
    items: Vec<(PathBuf, Artifact)>,
    skipped_protected: Vec<(PathBuf, String)>,
}

impl<'a> ScanCollector<'a> {
    pub fn new(guard: &'a SafetyGuard) -> Self {
        Self {
            guard,
            seen: BTreeSet::new(),
            items: Vec::new(),
            skipped_protected: Vec::new(),
        }
    }

    pub fn push(&mut self, category: ArtifactCategory, path: PathBuf, reason: impl Into<String>) {
        let dedup_key = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
        if self.seen.contains(&dedup_key)
            || dedup_key
                .ancestors()
                .skip(1)
                .any(|anc| self.seen.contains(anc))
        {
            return;
        }
        if let Err(err) = self.guard.check_deletable(&path) {
            self.skipped_protected.push((path, err.to_string()));
            return;
        }
        // If descendants were inserted before this ancestor, replace them with the ancestor entry.
        self.seen
            .retain(|existing| !existing.starts_with(&dedup_key));
        self.items
            .retain(|(existing_key, _)| !existing_key.starts_with(&dedup_key));
        self.seen.insert(dedup_key.clone());
        let size_bytes = path_size(&path);
        self.items.push((
            dedup_key,
            Artifact {
                category,
                path,
                size_bytes,
                reason: reason.into(),
            },
        ));
    }

    pub fn finish(self) -> ScanResult {
        let mut artifacts: Vec<Artifact> = self.items.into_iter().map(|(_, a)| a).collect();
        artifacts.sort_by(|a, b| {
            a.category
                .cmp(&b.category)
                .then_with(|| b.size_bytes.cmp(&a.size_bytes))
                .then_with(|| a.path.cmp(&b.path))
        });
        let total_bytes = artifacts
            .iter()
            .fold(0u64, |acc, a| acc.saturating_add(a.size_bytes));
        ScanResult {
            artifacts,
            skipped_protected: self.skipped_protected,
            total_bytes,
        }
    }
}

pub(crate) type DirCache = HashMap<PathBuf, Vec<(String, PathBuf)>>;

pub(crate) fn scan_dir_matches(
    dir: &Path,
    category: ArtifactCategory,
    query: &ScanQuery,
    collector: &mut ScanCollector<'_>,
    reason: &str,
    dir_cache: Option<&DirCache>,
) {
    if let Some(cached) = dir_cache.and_then(|c| c.get(dir)) {
        for (name, path) in cached {
            if query.matches_name(name) {
                collector.push(category, path.clone(), reason);
            }
        }
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if query.matches_name(&name) {
            collector.push(category, entry.path(), reason);
        }
    }
}

pub(crate) struct ResidualIndex {
    desktop: desktop::DesktopIndex,
    systemd: systemd::SystemdIndex,
    dir_cache: DirCache,
}

impl ResidualIndex {
    pub(crate) fn build(
        paths: &SystemPaths,
        config: &Config,
        deep: bool,
        cancel: &AtomicBool,
    ) -> Self {
        let mut dirs = vec![
            paths.config_dir.clone(),
            paths.data_dir.clone(),
            paths.cache_dir.clone(),
            paths.cache_dir.join("yay"),
            paths.cache_dir.join("paru/clone"),
            paths.cache_dir.join("fish/generated_completions"),
            paths.state_dir.clone(),
            paths.home.join(".var/app"),
            paths.home.join("snap"),
            paths.system_etc.clone(),
            paths.system_opt.clone(),
            paths.system_var.join("log"),
            paths.system_var.join("cache"),
            paths.system_var.join("lib"),
        ];
        if deep {
            dirs.push(paths.home.clone());
        }
        for raw in &config.paths.custom_scan_dirs {
            let expanded = paths.expand_tilde(raw);
            if !dirs.contains(&expanded) {
                dirs.push(expanded);
            }
        }
        let mut dir_cache = HashMap::new();
        for dir in dirs {
            if cancel.load(Ordering::Relaxed) {
                break;
            }
            if dir_cache.contains_key(&dir) {
                continue;
            }
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            let list: Vec<(String, PathBuf)> = entries
                .flatten()
                .map(|e| (e.file_name().to_string_lossy().into_owned(), e.path()))
                .collect();
            dir_cache.insert(dir, list);
        }
        Self {
            desktop: desktop::DesktopIndex::build(paths, cancel),
            systemd: systemd::SystemdIndex::build(paths, cancel),
            dir_cache,
        }
    }
}

pub(crate) fn scan_package_residuals_with_index(
    query: &ScanQuery,
    index: &ResidualIndex,
    paths: &SystemPaths,
    config: &Config,
    guard: &SafetyGuard,
    deep: bool,
) -> Result<ScanResult> {
    let mut collector = ScanCollector::new(guard);

    xdg::scan_residuals(
        query,
        paths,
        config,
        deep,
        Some(&index.dir_cache),
        &mut collector,
    );
    sandbox::scan_residuals(query, paths, Some(&index.dir_cache), &mut collector);
    system::scan_residuals(query, paths, Some(&index.dir_cache), &mut collector);
    index.desktop.scan(query, &mut collector);
    index.systemd.scan(query, &mut collector);

    Ok(collector.finish())
}

pub fn scan_package_residuals(
    query: &ScanQuery,
    paths: &SystemPaths,
    config: &Config,
    guard: &SafetyGuard,
    deep: bool,
) -> Result<ScanResult> {
    let mut collector = ScanCollector::new(guard);

    xdg::scan_residuals(query, paths, config, deep, None, &mut collector);
    sandbox::scan_residuals(query, paths, None, &mut collector);
    system::scan_residuals(query, paths, None, &mut collector);
    desktop::scan_residuals(query, paths, &mut collector);
    systemd::scan_residuals(query, paths, &mut collector);

    Ok(collector.finish())
}

pub fn scan_system_health(
    paths: &SystemPaths,
    _config: &Config,
    guard: &SafetyGuard,
    runner: &dyn CommandRunner,
    orphans_only: bool,
) -> Result<SystemHealthScan> {
    let inventory = collect_installed_inventory(runner, paths);
    let installed_ids = &inventory.ids;
    let path_bins = xdg::collect_path_executables(paths);

    let mut orphan_collector = ScanCollector::new(guard);
    if inventory.failed_managers.is_empty() {
        xdg::scan_orphans(paths, installed_ids, &path_bins, &mut orphan_collector);
    }
    sandbox::scan_orphans_with_status(
        paths,
        installed_ids,
        inventory.flatpak_ok,
        inventory.snap_ok,
        &mut orphan_collector,
    );
    let orphan_residuals = orphan_collector.finish().artifacts;
    let manager_orphans = collect_manager_orphans(runner);
    let failed_managers: Vec<String> = inventory
        .failed_managers
        .iter()
        .map(|s| (*s).to_string())
        .collect();

    if orphans_only {
        return Ok(SystemHealthScan {
            orphan_residuals,
            broken_desktops: Vec::new(),
            broken_systemd: Vec::new(),
            broken_mimeapps: Vec::new(),
            dead_symlinks: Vec::new(),
            manager_orphans,
            failed_managers,
        });
    }

    let mut desktop_collector = ScanCollector::new(guard);
    desktop::scan_broken(
        paths,
        installed_ids,
        inventory.flatpak_ok,
        &mut desktop_collector,
    );

    let mut systemd_collector = ScanCollector::new(guard);
    systemd::scan_broken_units(paths, &mut systemd_collector);

    let known_desktops = desktop::collect_known_desktop_ids(paths);
    let broken_mimeapps = references::scan_broken_mimeapps(paths, &known_desktops);

    let mut link_collector = ScanCollector::new(guard);
    systemd::scan_dead_symlinks(paths, &mut link_collector);

    Ok(SystemHealthScan {
        orphan_residuals,
        broken_desktops: desktop_collector.finish().artifacts,
        broken_systemd: systemd_collector.finish().artifacts,
        broken_mimeapps,
        dead_symlinks: link_collector.finish().artifacts,
        manager_orphans,
        failed_managers,
    })
}

pub fn scan_cleanable_caches(
    target: Option<&str>,
    paths: &SystemPaths,
    guard: &SafetyGuard,
) -> Result<ScanResult> {
    let mut collector = ScanCollector::new(guard);
    xdg::scan_caches(target, paths, &mut collector);
    Ok(collector.finish())
}

/// Scans user `mimeapps.list` files for broken `.desktop` handler references.
pub fn scan_broken_mimeapps_for_paths(paths: &SystemPaths) -> Vec<references::ConfigReference> {
    let known = desktop::collect_known_desktop_ids(paths);
    references::scan_broken_mimeapps(paths, &known)
}

/// Removes dangling `.desktop` handlers on the specified 1-based lines of `mimeapps_path`.
pub fn clean_broken_mimeapps_for_file(
    mimeapps_path: &Path,
    paths: &SystemPaths,
    broken_lines: &[usize],
    guard: &SafetyGuard,
) -> Result<usize> {
    let known = desktop::collect_known_desktop_ids(paths);
    references::clean_broken_mimeapps_lines(mimeapps_path, broken_lines, &known, guard)
}

/// Removes dangling `.desktop` handlers matching `(mime_key, token)` entries in `mimeapps_path`.
pub fn clean_broken_mimeapps_entries_for_file(
    mimeapps_path: &Path,
    paths: &SystemPaths,
    targets: &[(String, Vec<String>)],
    guard: &SafetyGuard,
) -> Result<usize> {
    let known = desktop::collect_known_desktop_ids(paths);
    references::clean_broken_mimeapps_entries(mimeapps_path, targets, &known, guard)
}

#[cfg(test)]
mod tests;
