use std::path::Path;
use walkdir::WalkDir;

use crate::paths::SystemPaths;
use crate::scanner::{ArtifactCategory, ScanCollector, ScanQuery};

const IGNORED_LOCK_SYMLINKS: &[&str] = &["SingletonLock", "SingletonCookie", "SingletonSocket"];

pub(crate) fn scan_residuals(
    query: &ScanQuery,
    paths: &SystemPaths,
    collector: &mut ScanCollector<'_>,
) {
    let unit_dirs = [
        paths.config_dir.join("systemd/user"),
        paths.data_dir.join("systemd/user"),
    ];
    for dir in unit_dirs {
        if !dir.is_dir() {
            continue;
        }
        for entry in WalkDir::new(&dir)
            .max_depth(3)
            .follow_links(false)
            .into_iter()
            .flatten()
        {
            let path = entry.path();
            if path == dir {
                continue;
            }
            let ft = entry.file_type();
            if ft.is_dir() && !ft.is_symlink() {
                continue;
            }
            let file_name = entry.file_name().to_string_lossy().into_owned();
            if query.matches_name(&file_name) || unit_exec_matches(path, query) {
                collector.push(
                    ArtifactCategory::Systemd,
                    path.to_path_buf(),
                    "Systemd user unit",
                );
            }
        }
    }
}

fn unit_exec_matches(path: &Path, query: &ScanQuery) -> bool {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return false;
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return false;
    }
    let Ok(raw) = std::fs::read_to_string(path) else {
        return false;
    };
    for line in raw.lines() {
        let trimmed = line.trim();
        if let Some(exec) = trimmed.strip_prefix("ExecStart=")
            && let Some(bin) = exec.split_whitespace().next()
        {
            let clean = bin.trim_start_matches(['-', '@', '+', '!']);
            let base = Path::new(clean)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(clean);
            if query.matches_name(base) {
                return true;
            }
        }
    }
    false
}

pub(crate) fn scan_dead_symlinks(paths: &SystemPaths, collector: &mut ScanCollector<'_>) {
    let roots = [
        (paths.home.join(".local/bin"), 1),
        (paths.data_dir.join("applications"), 1),
        (paths.config_dir.join("systemd/user"), 3),
        (paths.config_dir.clone(), 2),
    ];

    for (root, depth) in roots {
        if !root.is_dir() {
            continue;
        }
        for entry in WalkDir::new(&root)
            .max_depth(depth)
            .follow_links(false)
            .into_iter()
            .flatten()
        {
            let name = entry.file_name().to_string_lossy();
            if IGNORED_LOCK_SYMLINKS.contains(&name.as_ref()) {
                continue;
            }
            if entry.file_type().is_symlink() && !entry.path().exists() {
                let reason = match std::fs::read_link(entry.path()) {
                    Ok(target) => format!(
                        "Dead symlink -> {}",
                        crate::scanner::reverse::sanitize_terminal_text(
                            &paths.display_path(&target)
                        )
                    ),
                    Err(_) => "Dead symbolic link".into(),
                };
                collector.push(
                    ArtifactCategory::Symlink,
                    entry.path().to_path_buf(),
                    reason,
                );
            }
        }
    }
}
