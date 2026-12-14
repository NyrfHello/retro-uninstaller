use std::ffi::OsString;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Component, Path, PathBuf};

use crate::error::{Result, SmflError};

/// Atomically writes `bytes` to `dest`, refusing symlinks and creating a unique sibling temp file.
pub fn write_atomic_non_symlink(
    dest: &Path,
    bytes: &[u8],
    existing_mode: Option<u32>,
) -> Result<()> {
    if std::fs::symlink_metadata(dest).is_ok_and(|m| m.file_type().is_symlink()) {
        return Err(SmflError::SafetyViolation {
            path: dest.to_path_buf(),
            reason: format!("refusing to overwrite symlink {}", dest.display()),
        });
    }
    let parent = dest.parent().ok_or_else(|| {
        SmflError::Backup(format!("invalid destination parent: {}", dest.display()))
    })?;
    let base_name = dest
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("smfl-tmp");
    let pid = std::process::id();

    let mut tmp_file = None;
    let mut tmp_path = PathBuf::new();
    for attempt in 0..32u32 {
        let candidate = parent.join(format!(".{base_name}.smfl-tmp.{pid}.{attempt}"));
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
            Err(e) => return Err(SmflError::Io(e)),
        }
    }
    let mut file = tmp_file
        .ok_or_else(|| SmflError::Backup("failed creating unique temp file for rewrite".into()))?;
    if let Err(err) = file.write_all(bytes).and_then(|()| file.sync_all()) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(SmflError::Io(err));
    }
    drop(file);

    #[cfg(unix)]
    if let Some(mode) = existing_mode {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&tmp_path, std::fs::Permissions::from_mode(mode & 0o777));
    }
    #[cfg(not(unix))]
    let _ = existing_mode;

    if std::fs::symlink_metadata(dest).is_ok_and(|m| m.file_type().is_symlink()) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(SmflError::SafetyViolation {
            path: dest.to_path_buf(),
            reason: format!(
                "destination became a symlink during write: {}",
                dest.display()
            ),
        });
    }
    std::fs::rename(&tmp_path, dest)?;
    Ok(())
}

pub fn normalize_lexical(path: &Path) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    let mut is_rooted = false;
    for comp in path.components() {
        match comp {
            Component::RootDir => {
                out.push("/");
                is_rooted = true;
            }
            Component::Prefix(p) => {
                out.push(p.as_os_str());
                is_rooted = true;
            }
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() && !is_rooted {
                    return None;
                }
            }
            Component::Normal(s) => out.push(s),
        }
    }
    Some(out)
}

fn resolve_existing_prefix(path: &Path) -> PathBuf {
    let mut tail: Vec<OsString> = Vec::new();
    let mut cursor = path;
    loop {
        if let Ok(canon) = std::fs::canonicalize(cursor) {
            let mut out = canon;
            for seg in tail.iter().rev() {
                out.push(seg);
            }
            return out;
        }
        match (cursor.parent(), cursor.file_name()) {
            (Some(parent), Some(name)) => {
                tail.push(name.to_os_string());
                cursor = parent;
            }
            _ => return path.to_path_buf(),
        }
    }
}

pub(super) fn resolve_parent_canonical(path: &Path) -> PathBuf {
    match (path.parent(), path.file_name()) {
        (Some(parent), Some(name)) => resolve_existing_prefix(parent).join(name),
        _ => resolve_existing_prefix(path),
    }
}

pub(super) fn dedup_resolved(paths: impl Iterator<Item = PathBuf>) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for raw in paths {
        let lex = normalize_lexical(&raw).unwrap_or(raw);
        let canon = resolve_existing_prefix(&lex);
        if !out.contains(&lex) {
            out.push(lex);
        }
        if !out.contains(&canon) {
            out.push(canon);
        }
    }
    out
}
