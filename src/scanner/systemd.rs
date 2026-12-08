use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use walkdir::WalkDir;

use crate::paths::SystemPaths;
use crate::scanner::desktop::{binary_exists, extract_exec_cmd_and_args};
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
    for line in logical_unit_lines(&raw) {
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

fn logical_unit_lines(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut continuing = false;
    for raw_line in raw.lines() {
        let trimmed_end = raw_line.trim_end();
        let trimmed_start = trimmed_end.trim_start();
        if trimmed_start.starts_with('#') || trimmed_start.starts_with(';') {
            continue;
        }
        if !continuing && trimmed_start.is_empty() {
            continue;
        }
        let has_cont = trimmed_end.ends_with('\\');
        let piece = if has_cont {
            trimmed_end[..trimmed_end.len() - 1].trim_end()
        } else {
            trimmed_end
        };
        let piece_trimmed = piece.trim_start();
        if !cur.is_empty() && !piece_trimmed.is_empty() {
            cur.push(' ');
        }
        cur.push_str(piece_trimmed);
        if has_cont {
            continuing = true;
        } else {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
            continuing = false;
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

pub(crate) fn scan_broken_units(paths: &SystemPaths, collector: &mut ScanCollector<'_>) {
    for dir in [
        paths.config_dir.join("systemd/user"),
        paths.data_dir.join("systemd/user"),
    ] {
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
            let Ok(meta) = std::fs::symlink_metadata(path) else {
                continue;
            };
            if meta.file_type().is_symlink() || !meta.is_file() {
                continue;
            }
            let Ok(raw) = std::fs::read_to_string(path) else {
                continue;
            };
            for line in logical_unit_lines(&raw) {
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
                let raw_val = val.trim();
                const PREFIX_CHARS: &[char] = &['-', '@', '+', '!', ':'];
                let has_ignore_failure = raw_val
                    .chars()
                    .take_while(|c| PREFIX_CHARS.contains(c))
                    .any(|c| c == '-');
                // systemd '-' prefix anywhere in the leading prefix cluster ignores a missing binary
                if has_ignore_failure {
                    continue;
                }
                let cleaned_val = raw_val.trim_start_matches(PREFIX_CHARS);
                let Some((cmd, _)) = extract_exec_cmd_and_args(cleaned_val) else {
                    continue;
                };
                let cmd_clean = cmd.trim_start_matches(PREFIX_CHARS);
                let expanded_cmd: std::borrow::Cow<'_, str> = if let Some(rest) =
                    cmd_clean.strip_prefix("%h/")
                {
                    std::borrow::Cow::Owned(paths.home.join(rest).to_string_lossy().into_owned())
                } else if cmd_clean == "%h" {
                    std::borrow::Cow::Owned(paths.home.to_string_lossy().into_owned())
                } else {
                    std::borrow::Cow::Borrowed(cmd_clean)
                };
                if expanded_cmd.is_empty() || has_unexpanded_systemd_specifier(&expanded_cmd) {
                    continue;
                }
                if !binary_exists(&expanded_cmd, paths) {
                    collector.push(
                        ArtifactCategory::Systemd,
                        path.to_path_buf(),
                        format!("Broken systemd unit (missing '{cmd_clean}')"),
                    );
                    break;
                }
            }
        }
    }
}

fn has_unexpanded_systemd_specifier(cmd: &str) -> bool {
    let bytes = cmd.as_bytes();
    let mut i = 0;
    while i + 1 < bytes.len() {
        if bytes[i] == b'%' {
            if bytes[i + 1] == b'%' {
                i += 2;
                continue;
            }
            if bytes[i + 1].is_ascii_alphabetic() {
                return true;
            }
        }
        i += 1;
    }
    false
}
