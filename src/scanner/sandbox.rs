use std::collections::BTreeSet;

use crate::paths::SystemPaths;
use crate::scanner::{ArtifactCategory, DirCache, ScanCollector, ScanQuery, scan_dir_matches};

pub(crate) fn scan_residuals(
    query: &ScanQuery,
    paths: &SystemPaths,
    dir_cache: Option<&DirCache>,
    collector: &mut ScanCollector<'_>,
) {
    let flatpak_dir = paths.home.join(".var/app");
    scan_dir_matches(
        &flatpak_dir,
        ArtifactCategory::Sandbox,
        query,
        collector,
        "Flatpak user sandbox data",
        dir_cache,
    );

    let snap_dir = paths.home.join("snap");
    scan_dir_matches(
        &snap_dir,
        ArtifactCategory::Sandbox,
        query,
        collector,
        "Snap user sandbox data",
        dir_cache,
    );
}

pub(crate) fn scan_orphans(
    paths: &SystemPaths,
    installed_ids: &BTreeSet<String>,
    collector: &mut ScanCollector<'_>,
) {
    for dir in [paths.home.join(".var/app"), paths.home.join("snap")] {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            if name == "snapd" || installed_ids.contains(&name) {
                continue;
            }
            collector.push(
                ArtifactCategory::Sandbox,
                entry.path(),
                "Orphaned sandbox data directory",
            );
        }
    }
}
