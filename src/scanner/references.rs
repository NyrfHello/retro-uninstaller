use std::path::{Path, PathBuf};
use walkdir::WalkDir;

use crate::paths::SystemPaths;
use crate::scanner::ScanQuery;

mod mimeapps;

pub(crate) use mimeapps::parse_mime_entry_from_preview;
use mimeapps::partition_mimeapps_tokens;
pub use mimeapps::{
    clean_broken_mimeapps_entries, clean_broken_mimeapps_lines, clean_mimeapps_references,
    scan_broken_mimeapps,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigReference {
    pub path: PathBuf,
    pub line_number: usize,
    pub line_preview: String,
    pub is_mimeapps: bool,
}

/// Returns all user `mimeapps.list` paths per the XDG MIME Apps specification.
pub(crate) fn user_mimeapps_paths(paths: &SystemPaths) -> Vec<PathBuf> {
    let primary = paths.config_dir.join("mimeapps.list");
    let legacy = paths.data_dir.join("applications/mimeapps.list");
    if legacy != primary {
        vec![primary, legacy]
    } else {
        vec![primary]
    }
}

/// Collects user shell and WM config file paths checked for references (excluding `mimeapps.list`).
pub(crate) fn user_dotfile_paths(paths: &SystemPaths) -> Vec<PathBuf> {
    let mut files = vec![
        paths.home.join(".bashrc"),
        paths.home.join(".zshrc"),
        paths.config_dir.join("fish/config.fish"),
    ];
    for (dir, ext) in [
        (paths.config_dir.join("fish/conf.d"), "fish"),
        (paths.config_dir.join("hypr"), "conf"),
    ] {
        if dir.is_dir() {
            for entry in WalkDir::new(&dir)
                .max_depth(2)
                .follow_links(false)
                .into_iter()
                .flatten()
            {
                let ft = entry.file_type();
                let is_reg = ft.is_file()
                    || (ft.is_symlink()
                        && std::fs::metadata(entry.path()).is_ok_and(|m| m.is_file()));
                if is_reg && entry.path().extension().and_then(|e| e.to_str()) == Some(ext) {
                    files.push(entry.path().to_path_buf());
                }
            }
        }
    }
    files
}

/// Scans `mimeapps.list`, shell startup dotfiles, fish config, and Hyprland configs
/// for non-comment references matching `query`. Never mutates user files.
pub fn scan_config_references(query: &ScanQuery, paths: &SystemPaths) -> Vec<ConfigReference> {
    let mut out = Vec::new();
    for mimeapps in user_mimeapps_paths(paths) {
        scan_file_lines(&mimeapps, query, true, &mut out);
    }

    for dotfile in user_dotfile_paths(paths) {
        scan_file_lines(&dotfile, query, false, &mut out);
    }
    out
}

fn scan_file_lines(
    path: &Path,
    query: &ScanQuery,
    is_mimeapps: bool,
    out: &mut Vec<ConfigReference>,
) {
    let Ok(bytes) = std::fs::read(path) else {
        return;
    };
    let text = String::from_utf8_lossy(&bytes);
    for (idx, line) in text.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty()
            || trimmed.starts_with('#')
            || (is_mimeapps && trimmed.starts_with(';'))
        {
            continue;
        }
        if is_mimeapps && trimmed.starts_with('[') {
            continue;
        }
        let lower = trimmed.to_ascii_lowercase();
        if is_mimeapps {
            if let Some((_, rhs)) = trimmed.split_once('=')
                && partition_mimeapps_tokens(rhs, query).1 > 0
            {
                out.push(ConfigReference {
                    path: path.to_path_buf(),
                    line_number: idx + 1,
                    line_preview: trimmed.to_string(),
                    is_mimeapps: true,
                });
            } else if query
                .terms
                .iter()
                .any(|t| contains_term_boundary(&lower, t))
            {
                // Scheme handlers pointing to a different desktop file are manual warnings only
                out.push(ConfigReference {
                    path: path.to_path_buf(),
                    line_number: idx + 1,
                    line_preview: trimmed.to_string(),
                    is_mimeapps: false,
                });
            }
        } else if query
            .terms
            .iter()
            .any(|t| contains_term_boundary(&lower, t))
        {
            out.push(ConfigReference {
                path: path.to_path_buf(),
                line_number: idx + 1,
                line_preview: trimmed.to_string(),
                is_mimeapps: false,
            });
        }
    }
}

fn contains_term_boundary(haystack_lower: &str, term: &str) -> bool {
    if term.len() < 2 {
        return false;
    }
    let mut start = 0;
    while let Some(pos) = haystack_lower[start..].find(term) {
        let abs = start + pos;
        let end = abs + term.len();
        let left_ok = haystack_lower[..abs]
            .chars()
            .next_back()
            .is_none_or(|c| !c.is_alphanumeric());
        let right_ok = haystack_lower[end..]
            .chars()
            .next()
            .is_none_or(|c| !c.is_alphanumeric());
        if left_ok && right_ok {
            return true;
        }
        start = end;
    }
    false
}

#[cfg(test)]
mod tests;
