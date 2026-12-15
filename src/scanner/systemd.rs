use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use walkdir::WalkDir;

use crate::paths::SystemPaths;
use crate::scanner::desktop::{binary_exists, extract_exec_cmd_and_args};
use crate::scanner::{ArtifactCategory, ScanCollector, ScanQuery};

const IGNORED_LOCK_SYMLINKS: &[&str] = &[
    "SingletonLock",
    "SingletonCookie",
    "SingletonSocket",
    "lock",
    ".parentlock",
];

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

fn is_masked_unit(path: &Path) -> bool {
    std::fs::read_link(path).is_ok_and(|target| target == Path::new("/dev/null"))
}

fn extract_exec_start_bases(path: &Path) -> Vec<String> {
    if is_masked_unit(path) {
        return Vec::new();
    }
    let Ok(meta) = std::fs::metadata(path) else {
        return Vec::new();
    };
    if !meta.is_file() {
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

fn is_transient_lock_symlink(path: &Path, name: &str) -> bool {
    if IGNORED_LOCK_SYMLINKS.contains(&name) || name.starts_with(".#") {
        return true;
    }
    if (name.ends_with(".lock") || name.ends_with("Lock"))
        && let Ok(target) = std::fs::read_link(path)
    {
        return !target.to_string_lossy().contains('/');
    }
    false
}

fn is_dead_symlink(path: &Path) -> bool {
    match std::fs::metadata(path) {
        Ok(_) => false,
        Err(e) => e.kind() == std::io::ErrorKind::NotFound || e.raw_os_error() == Some(40),
    }
}

pub(crate) fn scan_dead_symlinks(paths: &SystemPaths, collector: &mut ScanCollector<'_>) {
    let roots = [
        (paths.home.join(".local/bin"), 1),
        (paths.data_dir.join("applications"), 4),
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
            if !entry.file_type().is_symlink() {
                continue;
            }
            let name = entry.file_name().to_string_lossy();
            if is_transient_lock_symlink(entry.path(), name.as_ref()) {
                continue;
            }
            if is_dead_symlink(entry.path()) {
                collector.push(
                    ArtifactCategory::Symlink,
                    entry.path().to_path_buf(),
                    "Dead symbolic link",
                );
            }
        }
    }
}

pub(crate) fn logical_unit_lines(raw: &str) -> Vec<String> {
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

fn expand_systemd_home<'a>(raw: &'a str, paths: &SystemPaths) -> std::borrow::Cow<'a, str> {
    if let Some(rest) = raw.strip_prefix("%h/") {
        std::borrow::Cow::Owned(paths.home.join(rest).to_string_lossy().into_owned())
    } else if raw == "%h" {
        std::borrow::Cow::Owned(paths.home.to_string_lossy().into_owned())
    } else {
        std::borrow::Cow::Borrowed(raw)
    }
}

fn unit_conditions_satisfied(lines: &[String], paths: &SystemPaths) -> bool {
    let mut has_trigger = false;
    let mut trigger_passed = false;
    for line in lines {
        let trimmed = line.trim();
        let Some((key, val)) = trimmed.split_once('=') else {
            continue;
        };
        if key.trim() != "ConditionPathExists" {
            continue;
        }
        let mut expr = val.trim();
        let is_trigger = expr.starts_with('|');
        if is_trigger {
            expr = &expr[1..];
            has_trigger = true;
        }
        let negated = expr.starts_with('!');
        if negated {
            expr = &expr[1..];
        }
        let expanded = expand_systemd_home(expr.trim(), paths);
        let cond_ok = if expanded.is_empty()
            || has_unexpanded_systemd_specifier(&expanded)
            || !Path::new(expanded.as_ref()).is_absolute()
        {
            true
        } else {
            let exists = std::fs::metadata(expanded.as_ref()).is_ok();
            if negated { !exists } else { exists }
        };
        if is_trigger {
            if cond_ok {
                trigger_passed = true;
            }
        } else if !cond_ok {
            return false;
        }
    }
    !has_trigger || trigger_passed
}

pub(crate) fn scan_broken_units(paths: &SystemPaths, collector: &mut ScanCollector<'_>) {
    let unit_dirs = [
        paths.config_dir.join("systemd/user"),
        paths.data_dir.join("systemd/user"),
    ];
    let canon_unit_dirs: Vec<PathBuf> = unit_dirs
        .iter()
        .map(|d| std::fs::canonicalize(d).unwrap_or_else(|_| d.clone()))
        .collect();
    let mut seen_canonical = HashSet::new();

    for dir in &unit_dirs {
        if !dir.is_dir() {
            continue;
        }
        for entry in WalkDir::new(dir)
            .max_depth(3)
            .follow_links(false)
            .into_iter()
            .flatten()
        {
            let path = entry.path();
            if path == dir || is_masked_unit(path) {
                continue;
            }
            let Ok(meta) = std::fs::metadata(path) else {
                continue;
            };
            if !meta.is_file() {
                continue;
            }
            if let Ok(canon) = std::fs::canonicalize(path) {
                if entry.file_type().is_symlink()
                    && canon_unit_dirs.iter().any(|ud| canon.starts_with(ud))
                {
                    // Internal .wants/ symlink to another unit already scanned in systemd/user
                    continue;
                }
                if !seen_canonical.insert(canon) {
                    continue;
                }
            }
            let Ok(raw) = std::fs::read_to_string(path) else {
                continue;
            };
            let lines = logical_unit_lines(&raw);
            if !unit_conditions_satisfied(&lines, paths) {
                continue;
            }
            for line in lines {
                let trimmed = line.trim();
                if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with(';') {
                    continue;
                }
                let Some((key, val)) = trimmed.split_once('=') else {
                    continue;
                };
                let key_trimmed = key.trim();
                if !matches!(
                    key_trimmed,
                    "ExecStart"
                        | "ExecStartPre"
                        | "ExecStartPost"
                        | "ExecReload"
                        | "ExecCondition"
                        | "TryExec"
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
                let expanded_cmd = expand_systemd_home(cmd_clean, paths);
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
