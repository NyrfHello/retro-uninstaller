use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

use crate::error::{Result, RetroError};
use crate::paths::SystemPaths;
use crate::safety::SafetyGuard;
use crate::scanner::ScanQuery;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigReference {
    pub path: PathBuf,
    pub line_number: usize,
    pub line_preview: String,
    pub is_mimeapps: bool,
}

/// Scans `mimeapps.list`, shell startup dotfiles, fish config, and Hyprland configs
/// for non-comment references matching `query`. Never mutates user files.
pub fn scan_config_references(query: &ScanQuery, paths: &SystemPaths) -> Vec<ConfigReference> {
    let mut out = Vec::new();
    let mimeapps = paths.config_dir.join("mimeapps.list");
    scan_file_lines(&mimeapps, query, true, &mut out);

    for dotfile in [
        paths.home.join(".bashrc"),
        paths.home.join(".zshrc"),
        paths.config_dir.join("fish/config.fish"),
    ] {
        scan_file_lines(&dotfile, query, false, &mut out);
    }

    collect_dir_ext_matches(
        &paths.config_dir.join("fish/conf.d"),
        "fish",
        query,
        &mut out,
    );
    collect_dir_ext_matches(&paths.config_dir.join("hypr"), "conf", query, &mut out);
    out
}

/// Splits a `mimeapps.list` RHS value list into (kept_tokens, removed_count).
fn partition_mimeapps_tokens<'a>(rhs: &'a str, query: &ScanQuery) -> (Vec<&'a str>, usize) {
    let mut kept = Vec::new();
    let mut removed = 0usize;
    for tok in rhs.split(';').map(str::trim).filter(|t| !t.is_empty()) {
        if query.matches_name(tok) {
            removed += 1;
        } else {
            kept.push(tok);
        }
    }
    (kept, removed)
}

/// Safely removes matching app `.desktop` handler entries from `mimeapps.list`,
/// validating the destination with `SafetyGuard`, preserving unrelated handlers on shared lines,
/// refusing symlinked dotfile-managed files, and writing atomically.
pub fn clean_mimeapps_references(
    mimeapps_path: &Path,
    query: &ScanQuery,
    guard: &SafetyGuard,
) -> Result<usize> {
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

    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with('[') {
            new_lines.push(line.to_string());
            continue;
        }
        let Some((lhs, rhs)) = line.split_once('=') else {
            new_lines.push(line.to_string());
            continue;
        };

        let rhs_trimmed = rhs.trim();
        let had_trailing_semi = rhs_trimmed.ends_with(';');
        let (kept, line_removed) = partition_mimeapps_tokens(rhs_trimmed, query);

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
        write_atomic_non_symlink(mimeapps_path, out.as_bytes(), &meta)?;
    }

    Ok(removed_entries)
}

fn write_atomic_non_symlink(
    dest: &Path,
    bytes: &[u8],
    existing_meta: &std::fs::Metadata,
) -> Result<()> {
    let parent = dest.parent().ok_or_else(|| {
        RetroError::Backup(format!("invalid destination parent: {}", dest.display()))
    })?;
    let base_name = dest
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("mimeapps.list");
    let pid = std::process::id();

    let mut tmp_file = None;
    let mut tmp_path = PathBuf::new();
    for attempt in 0..32u32 {
        let candidate = parent.join(format!(".{base_name}.retro-tmp.{pid}.{attempt}"));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(f) => {
                tmp_path = candidate;
                tmp_file = Some(f);
                break;
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(RetroError::Io(e)),
        }
    }
    let mut file = tmp_file
        .ok_or_else(|| RetroError::Backup("failed creating unique temp file for rewrite".into()))?;
    if let Err(err) = file.write_all(bytes).and_then(|()| file.sync_all()) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(RetroError::Io(err));
    }
    drop(file);

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(
            &tmp_path,
            std::fs::Permissions::from_mode(existing_meta.permissions().mode() & 0o777),
        );
    }
    #[cfg(not(unix))]
    let _ = existing_meta;

    // Re-check right before rename so target cannot swap to a symlink during rewrite.
    if std::fs::symlink_metadata(dest).is_ok_and(|m| m.file_type().is_symlink()) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(RetroError::SafetyViolation {
            path: dest.to_path_buf(),
            reason: "destination became a symlink during mimeapps rewrite".into(),
        });
    }
    std::fs::rename(&tmp_path, dest)?;
    Ok(())
}

fn collect_dir_ext_matches(
    dir: &Path,
    ext: &str,
    query: &ScanQuery,
    out: &mut Vec<ConfigReference>,
) {
    if !dir.is_dir() {
        return;
    }
    for entry in WalkDir::new(dir)
        .max_depth(2)
        .follow_links(false)
        .into_iter()
        .flatten()
    {
        if entry.file_type().is_file()
            && entry.path().extension().and_then(|e| e.to_str()) == Some(ext)
        {
            scan_file_lines(entry.path(), query, false, out);
        }
    }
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
