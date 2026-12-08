use std::path::{Path, PathBuf};
use walkdir::WalkDir;

use crate::error::{Result, RetroError};
use crate::paths::SystemPaths;
use crate::safety::{SafetyGuard, write_atomic_non_symlink};
use crate::scanner::ScanQuery;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigReference {
    pub path: PathBuf,
    pub line_number: usize,
    pub line_preview: String,
    pub is_mimeapps: bool,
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
                if entry.file_type().is_file()
                    && entry.path().extension().and_then(|e| e.to_str()) == Some(ext)
                {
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
    let mimeapps = paths.config_dir.join("mimeapps.list");
    scan_file_lines(&mimeapps, query, true, &mut out);

    for dotfile in user_dotfile_paths(paths) {
        scan_file_lines(&dotfile, query, false, &mut out);
    }
    out
}

/// Splits a `mimeapps.list` RHS value list into (kept_tokens, removed_count) using a predicate.
fn partition_by<F>(rhs: &str, mut should_remove: F) -> (Vec<&str>, usize)
where
    F: FnMut(&str) -> bool,
{
    let mut kept = Vec::new();
    let mut removed = 0usize;
    for tok in rhs.split(';').map(str::trim).filter(|t| !t.is_empty()) {
        if should_remove(tok) {
            removed += 1;
        } else {
            kept.push(tok);
        }
    }
    (kept, removed)
}

fn partition_mimeapps_tokens<'a>(rhs: &'a str, query: &ScanQuery) -> (Vec<&'a str>, usize) {
    partition_by(rhs, |tok| query.matches_name(tok))
}

fn rewrite_mimeapps_filtered<F>(
    mimeapps_path: &Path,
    guard: &SafetyGuard,
    mut should_remove: F,
) -> Result<usize>
where
    F: FnMut(usize, &str, bool, &str) -> bool,
{
    guard.check_restorable(mimeapps_path)?;
    let Ok(meta) = std::fs::symlink_metadata(mimeapps_path) else {
        return Ok(0);
    };
    if meta.file_type().is_symlink() {
        return Err(RetroError::SafetyViolation {
            path: mimeapps_path.to_path_buf(),
            reason: "refusing to edit symlinked mimeapps.list; remove handler entries manually"
                .into(),
        });
    }

    let raw = std::fs::read_to_string(mimeapps_path)?;
    let had_trailing_newline = raw.ends_with('\n');
    let mut new_lines = Vec::new();
    let mut removed_entries = 0usize;
    let mut active_section = true;

    for (idx, line) in raw.lines().enumerate() {
        let line_number = idx + 1;
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            new_lines.push(line.to_string());
            continue;
        }
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            active_section = !trimmed.eq_ignore_ascii_case("[Removed Associations]");
            new_lines.push(line.to_string());
            continue;
        }
        let Some((lhs, rhs)) = line.split_once('=') else {
            new_lines.push(line.to_string());
            continue;
        };

        let key_lower = lhs.trim().to_ascii_lowercase();
        let rhs_trimmed = rhs.trim();
        let had_trailing_semi = rhs_trimmed.ends_with(';');
        let (kept, line_removed) = partition_by(rhs_trimmed, |tok| {
            should_remove(line_number, &key_lower, active_section, tok)
        });

        if line_removed == 0 {
            new_lines.push(line.to_string());
            continue;
        }

        removed_entries += line_removed;
        if kept.is_empty() {
            continue;
        }

        let mut rebuilt = format!("{}={}", lhs.trim_end(), kept.join(";"));
        if had_trailing_semi {
            rebuilt.push(';');
        }
        new_lines.push(rebuilt);
    }

    if removed_entries > 0 {
        let mut out = new_lines.join("\n");
        if had_trailing_newline {
            out.push('\n');
        }
        #[cfg(unix)]
        let mode = {
            use std::os::unix::fs::PermissionsExt;
            Some(meta.permissions().mode())
        };
        #[cfg(not(unix))]
        let mode = None;
        write_atomic_non_symlink(mimeapps_path, out.as_bytes(), mode)?;
    }

    Ok(removed_entries)
}

/// Safely removes matching app `.desktop` handler entries from `mimeapps.list`,
/// validating the destination with `SafetyGuard`, preserving unrelated handlers on shared lines,
/// refusing symlinked dotfile-managed files, and writing atomically.
pub fn clean_mimeapps_references(
    mimeapps_path: &Path,
    query: &ScanQuery,
    guard: &SafetyGuard,
) -> Result<usize> {
    rewrite_mimeapps_filtered(mimeapps_path, guard, |_, _, _, tok| query.matches_name(tok))
}

/// Scans `~/.config/mimeapps.list` for default/added MIME handlers whose `.desktop` file is missing.
pub fn scan_broken_mimeapps(
    paths: &SystemPaths,
    known_desktop_ids: &std::collections::BTreeSet<String>,
) -> Vec<ConfigReference> {
    let mimeapps = paths.config_dir.join("mimeapps.list");
    let Ok(bytes) = std::fs::read(&mimeapps) else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&bytes);
    let mut out = Vec::new();
    let mut active_section = true;

    for (idx, line) in text.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            active_section = !trimmed.eq_ignore_ascii_case("[Removed Associations]");
            continue;
        }
        if !active_section {
            continue;
        }
        let Some((_, rhs)) = trimmed.split_once('=') else {
            continue;
        };
        let has_missing = rhs
            .split(';')
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .any(|tok| {
                let lower = tok.to_ascii_lowercase();
                lower.ends_with(".desktop") && !known_desktop_ids.contains(&lower)
            });
        if has_missing {
            out.push(ConfigReference {
                path: mimeapps.clone(),
                line_number: idx + 1,
                line_preview: trimmed.to_string(),
                is_mimeapps: true,
            });
        }
    }
    out
}

/// Strips missing `.desktop` handler tokens from targeted lines in `mimeapps.list`.
pub fn clean_broken_mimeapps_lines(
    mimeapps_path: &Path,
    broken_lines: &[usize],
    known_desktop_ids: &std::collections::BTreeSet<String>,
    guard: &SafetyGuard,
) -> Result<usize> {
    let line_set: std::collections::BTreeSet<usize> = broken_lines.iter().copied().collect();
    rewrite_mimeapps_filtered(mimeapps_path, guard, |line_num, _, active_section, tok| {
        if !active_section || !line_set.contains(&line_num) {
            return false;
        }
        let lower = tok.to_ascii_lowercase();
        lower.ends_with(".desktop") && !known_desktop_ids.contains(&lower)
    })
}

/// Strips missing `.desktop` handler tokens matching `(mime_key, candidate_tokens)` cleanly
/// without relying on volatile scan-time 1-based line numbers.
pub fn clean_broken_mimeapps_entries(
    mimeapps_path: &Path,
    targets: &[(String, Vec<String>)],
    known_desktop_ids: &std::collections::BTreeSet<String>,
    guard: &SafetyGuard,
) -> Result<usize> {
    rewrite_mimeapps_filtered(mimeapps_path, guard, |_, key_lower, active_section, tok| {
        if !active_section {
            return false;
        }
        let tok_lower = tok.to_ascii_lowercase();
        if !tok_lower.ends_with(".desktop") || known_desktop_ids.contains(&tok_lower) {
            return false;
        }
        targets.iter().any(|(mime_key, missing_toks)| {
            mime_key == key_lower
                && (missing_toks.is_empty() || missing_toks.iter().any(|m| m == &tok_lower))
        })
    })
}

pub(crate) fn parse_mime_entry_from_preview(preview: &str) -> Option<(String, Vec<String>)> {
    let (lhs, rhs) = preview.split_once('=')?;
    let mime_key = lhs.trim().to_ascii_lowercase();
    if mime_key.is_empty() {
        return None;
    }
    let tokens: Vec<String> = rhs
        .split(';')
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty() && s.ends_with(".desktop"))
        .collect();
    Some((mime_key, tokens))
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
        if trimmed.is_empty() || trimmed.starts_with('#') {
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
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn scans_mimeapps_shell_fish_and_hypr_without_false_positives_or_comments() {
        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        std::fs::create_dir_all(paths.config_dir.join("fish/conf.d")).unwrap();
        std::fs::create_dir_all(paths.config_dir.join("hypr")).unwrap();

        std::fs::write(
            paths.config_dir.join("mimeapps.list"),
            "[Default Applications]\n# x-scheme-handler/discord=discord.desktop\nx-scheme-handler/discord=com.discordapp.Discord.desktop\ntext/plain=kate.desktop;discord.desktop;\n",
        )
        .unwrap();
        std::fs::write(
            paths.home.join(".bashrc"),
            "# export DISCORD_SKIP=1\nalias chat='discord --start-minimized'\nexport PATH=\"$HOME/notdiscordish:$PATH\"\n",
        )
        .unwrap();
        std::fs::write(
            paths.config_dir.join("fish/conf.d/apps.fish"),
            "abbr -a dc discord\n",
        )
        .unwrap();
        std::fs::write(
            paths.config_dir.join("hypr/bindings.conf"),
            "bind = $mainMod, D, exec, discord\n",
        )
        .unwrap();

        let query = ScanQuery::from_packages("discord", &[]);
        let refs = scan_config_references(&query, &paths);
        assert_eq!(refs.len(), 5);
        assert_eq!(refs.iter().filter(|r| r.is_mimeapps).count(), 2);
        assert!(
            refs.iter()
                .any(|r| r.path.ends_with(".bashrc") && r.line_number == 2)
        );
        assert!(refs.iter().any(|r| r.path.ends_with("apps.fish")));
        assert!(refs.iter().any(|r| r.path.ends_with("bindings.conf")));
    }

    #[test]
    fn clean_mimeapps_preserves_other_handlers_and_skips_symlinks() {
        use crate::config::Config;

        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let guard = SafetyGuard::new(&paths, &Config::default());
        std::fs::create_dir_all(&paths.config_dir).unwrap();
        let mimeapps = paths.config_dir.join("mimeapps.list");
        std::fs::write(
            &mimeapps,
            "[Default Applications]\nx-scheme-handler/discord=com.discordapp.Discord.desktop\nx-scheme-handler/discord-custom=other-browser.desktop\ntext/plain=kate.desktop;discord.desktop;\n",
        )
        .unwrap();

        let query = ScanQuery::from_packages("discord", &[]);
        let scanned = scan_config_references(&query, &paths);
        assert_eq!(scanned.iter().filter(|r| r.is_mimeapps).count(), 2);
        assert_eq!(scanned.iter().filter(|r| !r.is_mimeapps).count(), 1);

        let removed = clean_mimeapps_references(&mimeapps, &query, &guard).unwrap();
        assert_eq!(removed, 2);

        let updated = std::fs::read_to_string(&mimeapps).unwrap();
        assert_eq!(
            updated,
            "[Default Applications]\nx-scheme-handler/discord-custom=other-browser.desktop\ntext/plain=kate.desktop;\n"
        );

        let after_clean = scan_config_references(&query, &paths);
        assert_eq!(after_clean.iter().filter(|r| r.is_mimeapps).count(), 0);

        #[cfg(unix)]
        {
            let link = paths.config_dir.join("sym-mimeapps.list");
            std::os::unix::fs::symlink(&mimeapps, &link).unwrap();
            assert!(clean_mimeapps_references(&link, &query, &guard).is_err());
        }
    }
}
