use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use walkdir::WalkDir;

use crate::paths::SystemPaths;
use crate::scanner::desktop::extract_exec_cmd_and_args;
use crate::scanner::{ArtifactCategory, ScanCollector, ScanQuery};

const IGNORED_LOCK_SYMLINKS: &[&str] = &["SingletonLock", "SingletonCookie", "SingletonSocket"];

#[derive(Default)]
pub(crate) struct SystemdIndex {
    units: Vec<(PathBuf, String, Vec<String>)>,
}

impl SystemdIndex {
    pub(crate) fn build(paths: &SystemPaths, cancel: &AtomicBool) -> Self {
        let mut index = Self::default();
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
                if cancel.load(Ordering::Relaxed) {
                    return index;
                }
                let path = entry.path();
                if path == dir {
                    continue;
                }
                let ft = entry.file_type();
                if ft.is_dir() && !ft.is_symlink() {
                    continue;
                }
                let file_name = entry.file_name().to_string_lossy().into_owned();
                let exec_bases = extract_exec_start_bases(path);
                index
                    .units
                    .push((path.to_path_buf(), file_name, exec_bases));
            }
        }
        index
    }

    pub(crate) fn scan(&self, query: &ScanQuery, collector: &mut ScanCollector<'_>) {
        for (path, file_name, exec_bases) in &self.units {
            if query.matches_name(file_name) || exec_bases.iter().any(|b| query.matches_name(b)) {
                collector.push(ArtifactCategory::Systemd, path.clone(), "Systemd user unit");
            }
        }
    }
}

pub(crate) fn scan_residuals(
    query: &ScanQuery,
    paths: &SystemPaths,
    collector: &mut ScanCollector<'_>,
) {
    let cancel = AtomicBool::new(false);
    SystemdIndex::build(paths, &cancel).scan(query, collector);
}

fn extract_exec_start_bases(path: &Path) -> Vec<String> {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return Vec::new();
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Vec::new();
    }
    let Ok(raw) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let mut bases = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with(';') {
            continue;
        }
        let Some((key, val)) = trimmed.split_once('=') else {
            continue;
        };
        if !matches!(
            key.trim(),
            "ExecStart" | "ExecStartPre" | "ExecStartPost" | "ExecReload"
        ) {
            continue;
        }
        let cleaned_val = val.trim().trim_start_matches(['-', '@', '+', '!', ':']);
        let Some((cmd, _)) = extract_exec_cmd_and_args(cleaned_val) else {
            continue;
        };
        let clean = cmd.trim_start_matches(['-', '@', '+', '!', ':']);
        let base = Path::new(clean)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(clean);
        if !base.is_empty() && !bases.iter().any(|b| b == base) {
            bases.push(base.to_string());
        }
    }
    bases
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
                collector.push(
                    ArtifactCategory::Symlink,
                    entry.path().to_path_buf(),
                    "Dead symbolic link",
                );
            }
        }
    }
}
