use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::disktree::size::path_size;
use crate::error::{Result, RetroError};
use crate::paths::SystemPaths;
use crate::safety::SafetyGuard;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrashItem {
    pub id: String,
    pub data_path: PathBuf,
    pub info_path: PathBuf,
    pub original_path: PathBuf,
    pub deletion_date: String,
    pub deleted_unix_secs: u64,
    pub size_bytes: u64,
    pub is_dir: bool,
    pub is_symlink: bool,
}

/// Returns the user's FreeDesktop Trash directory (`$XDG_DATA_HOME/Trash`).
pub fn trash_dir(paths: &SystemPaths) -> PathBuf {
    paths.data_dir.join("Trash")
}

/// Validates whether `target` can safely be moved into FreeDesktop Trash.
pub fn check_trashable(target: &Path, paths: &SystemPaths, guard: &SafetyGuard) -> Result<()> {
    guard.check_deletable(target)?;
    let abs_target = if target.is_relative() {
        std::env::current_dir()
            .map(|cwd| cwd.join(target))
            .unwrap_or_else(|_| target.to_path_buf())
    } else {
        target.to_path_buf()
    };
    let norm_target = crate::safety::normalize_lexical(&abs_target).unwrap_or(abs_target);
    let canon_target = canonical_preserving_leaf(&norm_target);

    let trash_root = trash_dir(paths);
    let backup_root = paths.backup_dir();
    let trash_variants = [
        crate::safety::normalize_lexical(&trash_root).unwrap_or_else(|| trash_root.clone()),
        resolve_existing_prefix(&trash_root),
    ];
    let backup_variants = [
        crate::safety::normalize_lexical(&backup_root).unwrap_or_else(|| backup_root.clone()),
        resolve_existing_prefix(&backup_root),
    ];

    for tv in &trash_variants {
        if paths_overlap(&norm_target, tv) || paths_overlap(&canon_target, tv) {
            return Err(RetroError::SafetyViolation {
                path: target.to_path_buf(),
                reason: "cannot move Trash directory or trashed items into Trash".into(),
            });
        }
    }
    for bv in &backup_variants {
        if paths_overlap(&norm_target, bv) || paths_overlap(&canon_target, bv) {
            return Err(RetroError::SafetyViolation {
                path: target.to_path_buf(),
                reason: "cannot trash rollback backups from Trash action".into(),
            });
        }
    }
    Ok(())
}

/// Moves `target` to FreeDesktop Trash (`$XDG_DATA_HOME/Trash/{files,info}`) cleanly without compression.
pub fn move_to_trash(target: &Path, paths: &SystemPaths, guard: &SafetyGuard) -> Result<TrashItem> {
    check_trashable(target, paths, guard)?;
    let trash_root = trash_dir(paths);

    let meta = fs::symlink_metadata(target)?;
    let is_symlink = meta.file_type().is_symlink();
    let is_dir = !is_symlink && meta.is_dir();
    let size_bytes = path_size(target);

    let files_dir = trash_root.join("files");
    let info_dir = trash_root.join("info");
    fs::create_dir_all(&files_dir)?;
    fs::create_dir_all(&info_dir)?;

    let base_name = target
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty() && *n != "." && *n != "..")
        .unwrap_or("item");

    let now_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let deletion_date = format_iso_utc(now_secs);
    let encoded_path = encode_trash_path(target);
    let info_body = format!("[Trash Info]\nPath={encoded_path}\nDeletionDate={deletion_date}\n");

    let (id, data_path, info_path, mut info_file) =
        reserve_trash_slot(&files_dir, &info_dir, base_name)?;

    if let Err(err) = info_file.write_all(info_body.as_bytes()) {
        drop(info_file);
        let _ = fs::remove_file(&info_path);
        return Err(RetroError::Io(err));
    }
    drop(info_file);

    if let Err(err) = move_entry_preserving_symlinks(target, &data_path, Some(guard)) {
        let _ = fs::remove_file(&info_path);
        return Err(err);
    }

    Ok(TrashItem {
        id,
        data_path,
        info_path,
        original_path: target.to_path_buf(),
        deletion_date,
        deleted_unix_secs: now_secs,
        size_bytes,
        is_dir,
        is_symlink,
    })
}

/// Lists all valid trashed entries stored in FreeDesktop Trash, newest first.
pub fn list_trash(paths: &SystemPaths) -> Result<Vec<TrashItem>> {
    let trash_root = trash_dir(paths);
    let files_dir = trash_root.join("files");
    let info_dir = trash_root.join("info");
    if !info_dir.is_dir() {
        return Ok(Vec::new());
    }

    let mut out = Vec::new();
    for entry in fs::read_dir(&info_dir)? {
        let entry = entry?;
        let info_path = entry.path();
        let file_name = entry.file_name();
        let Some(name_str) = file_name.to_str() else {
            continue;
        };
        let Some(id) = name_str.strip_suffix(".trashinfo") else {
            continue;
        };
        if !is_valid_trash_id(id) {
            continue;
        }
        let data_path = files_dir.join(id);
        let Ok(meta) = fs::symlink_metadata(&data_path) else {
            continue;
        };
        let Ok(raw_info) = fs::read_to_string(&info_path) else {
            continue;
        };
        let Some((original_path, deletion_date, deleted_unix_secs)) =
            parse_trashinfo(&raw_info, &trash_root)
        else {
            continue;
        };
        let is_symlink = meta.file_type().is_symlink();
        let is_dir = !is_symlink && meta.is_dir();
        let size_bytes = path_size(&data_path);
        out.push(TrashItem {
            id: id.to_string(),
            data_path,
            info_path,
            original_path,
            deletion_date,
            deleted_unix_secs,
            size_bytes,
            is_dir,
            is_symlink,
        });
    }

    out.sort_by(|a, b| {
        b.deleted_unix_secs
            .cmp(&a.deleted_unix_secs)
            .then_with(|| b.size_bytes.cmp(&a.size_bytes))
            .then_with(|| a.id.cmp(&b.id))
    });
    Ok(out)
}

/// Restores a trashed entry back to its original path without clobbering existing files.
pub fn restore_trash_item(
    item: &TrashItem,
    paths: &SystemPaths,
    guard: &SafetyGuard,
) -> Result<PathBuf> {
    let _ = paths;
    validate_trash_item_paths(item)?;
    if fs::symlink_metadata(&item.data_path).is_err() {
        return Err(RetroError::NotFound(format!(
            "Trashed item '{}' no longer exists",
            item.data_path.display()
        )));
    }

    guard.check_restorable(&item.original_path)?;
    if fs::symlink_metadata(&item.original_path).is_ok() {
        return Err(RetroError::Restore(format!(
            "destination already exists: {}",
            item.original_path.display()
        )));
    }

    if let Some(parent) = item.original_path.parent()
        && !parent.as_os_str().is_empty()
    {
        guard.check_restorable(parent)?;
        if fs::symlink_metadata(parent).is_err() {
            fs::create_dir_all(parent)?;
        }
        guard.check_restorable(&item.original_path)?;
    }

    move_entry_preserving_symlinks(&item.data_path, &item.original_path, None)?;
    if item.info_path.exists() {
        let _ = fs::remove_file(&item.info_path);
    }
    Ok(item.original_path.clone())
}

/// Permanently deletes a single entry and its `.trashinfo` from Trash.
pub fn delete_trash_item(item: &TrashItem, guard: &SafetyGuard) -> Result<()> {
    validate_trash_item_paths(item)?;
    guard.check_deletable(&item.data_path)?;
    guard.check_deletable(&item.info_path)?;
    if let Ok(meta) = fs::symlink_metadata(&item.data_path) {
        if meta.file_type().is_symlink() || !meta.is_dir() {
            fs::remove_file(&item.data_path)?;
        } else {
            fs::remove_dir_all(&item.data_path)?;
        }
    }
    if fs::symlink_metadata(&item.info_path).is_ok() {
        fs::remove_file(&item.info_path)?;
    }
    Ok(())
}

/// Permanently empties all entries inside Trash, returning `(removed_count, reclaimed_bytes)`.
pub fn empty_trash(paths: &SystemPaths, guard: &SafetyGuard) -> Result<(usize, u64)> {
    let items = list_trash(paths)?;
    let mut removed = 0usize;
    let mut bytes = 0u64;
    for item in items {
        bytes = bytes.saturating_add(item.size_bytes);
        delete_trash_item(&item, guard)?;
        removed += 1;
    }
    Ok((removed, bytes))
}

fn is_valid_trash_id(id: &str) -> bool {
    !id.is_empty()
        && id != "."
        && id != ".."
        && !id.contains('/')
        && !id.contains('\\')
        && !id.contains('\0')
}

fn validate_trash_item_paths(item: &TrashItem) -> Result<()> {
    if !is_valid_trash_id(&item.id) {
        return Err(RetroError::SafetyViolation {
            path: item.data_path.clone(),
            reason: format!("invalid trash item id '{}'", item.id),
        });
    }
    let ends_with_dot = |p: &Path| {
        let s = p.as_os_str().to_string_lossy();
        s == "." || s == ".." || s.ends_with("/.") || s.ends_with("\\.")
    };
    let has_parent_dir = |p: &Path| {
        p.components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    };
    if ends_with_dot(&item.data_path)
        || ends_with_dot(&item.info_path)
        || has_parent_dir(&item.data_path)
        || has_parent_dir(&item.info_path)
    {
        return Err(RetroError::SafetyViolation {
            path: item.data_path.clone(),
            reason: "refusing trash operation on path with traversal components".into(),
        });
    }
    let data_parent = item.data_path.parent();
    let info_parent = item.info_path.parent();
    let expected_info = format!("{}.trashinfo", item.id);
    let data_ok = data_parent.and_then(|p| p.file_name()) == Some(std::ffi::OsStr::new("files"))
        && item.data_path.file_name().and_then(|n| n.to_str()) == Some(item.id.as_str());
    let info_ok = info_parent.and_then(|p| p.file_name()) == Some(std::ffi::OsStr::new("info"))
        && item.info_path.file_name().and_then(|n| n.to_str()) == Some(expected_info.as_str());
    let same_trash_root = data_parent.and_then(|p| p.parent())
        == info_parent.and_then(|p| p.parent())
        && data_parent.and_then(|p| p.parent()).is_some();
    if !data_ok || !info_ok || !same_trash_root {
        return Err(RetroError::SafetyViolation {
            path: item.data_path.clone(),
            reason: "trash item paths must reside directly under Trash/{files,info}".into(),
        });
    }
    Ok(())
}

fn canonical_preserving_leaf(path: &Path) -> PathBuf {
    let norm = crate::safety::normalize_lexical(path).unwrap_or_else(|| path.to_path_buf());
    let is_symlink = fs::symlink_metadata(&norm)
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(false);
    if is_symlink {
        match (norm.parent(), norm.file_name()) {
            (Some(parent), Some(name)) => resolve_existing_prefix(parent).join(name),
            _ => norm,
        }
    } else {
        resolve_existing_prefix(&norm)
    }
}

fn resolve_existing_prefix(path: &Path) -> PathBuf {
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    let mut cursor = path;
    loop {
        if let Ok(canon) = fs::canonicalize(cursor) {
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

fn paths_overlap(a: &Path, b: &Path) -> bool {
    a == b || a.starts_with(b) || b.starts_with(a)
}

fn reserve_trash_slot(
    files_dir: &Path,
    info_dir: &Path,
    base_name: &str,
) -> Result<(String, PathBuf, PathBuf, fs::File)> {
    let (stem, ext) = split_stem_ext(base_name);
    for idx in 0..10_000u32 {
        let id = if idx == 0 {
            base_name.to_string()
        } else if let Some(ext) = ext {
            format!("{stem}.{idx}.{ext}")
        } else {
            format!("{stem}.{idx}")
        };
        let data_path = files_dir.join(&id);
        if fs::symlink_metadata(&data_path).is_ok() {
            continue;
        }
        let info_path = info_dir.join(format!("{id}.trashinfo"));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&info_path)
        {
            Ok(f) => return Ok((id, data_path, info_path, f)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(RetroError::Io(e)),
        }
    }
    Err(RetroError::InvalidTarget(format!(
        "too many filename collisions in Trash for '{base_name}'"
    )))
}

fn split_stem_ext(name: &str) -> (&str, Option<&str>) {
    if let Some((stem, ext)) = name.rsplit_once('.')
        && !stem.is_empty()
    {
        return (stem, Some(ext));
    }
    (name, None)
}

fn move_entry_preserving_symlinks(
    src: &Path,
    dst: &Path,
    guard: Option<&SafetyGuard>,
) -> Result<()> {
    match fs::rename(src, dst) {
        Ok(()) => Ok(()),
        Err(e) if is_cross_device(&e) => {
            if let Err(copy_err) = copy_recursive_preserving_symlinks(src, dst) {
                let _ = remove_any(dst);
                return Err(copy_err);
            }
            if let Err(rm_err) = match guard {
                Some(g) => g.safe_remove(src),
                None => remove_any(src),
            } {
                let _ = remove_any(dst);
                return Err(rm_err);
            }
            Ok(())
        }
        Err(e) => Err(RetroError::Io(e)),
    }
}

fn is_cross_device(err: &std::io::Error) -> bool {
    err.kind() == std::io::ErrorKind::CrossesDevices || err.raw_os_error() == Some(18)
}

fn copy_recursive_preserving_symlinks(src: &Path, dst: &Path) -> Result<()> {
    let meta = fs::symlink_metadata(src)?;
    if meta.file_type().is_symlink() {
        let link_target = fs::read_link(src)?;
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(link_target, dst)?;
        }
        #[cfg(not(unix))]
        {
            let _ = link_target;
        }
        return Ok(());
    }
    if meta.is_dir() {
        fs::create_dir_all(dst)?;
        for entry in fs::read_dir(src)? {
            let entry = entry?;
            let child_dst = dst.join(entry.file_name());
            copy_recursive_preserving_symlinks(&entry.path(), &child_dst)?;
        }
        let _ = fs::set_permissions(dst, meta.permissions());
        return Ok(());
    }
    if !meta.is_file() {
        return Err(RetroError::SafetyViolation {
            path: src.to_path_buf(),
            reason: "refusing to copy non-regular special file (FIFO, socket, or device)".into(),
        });
    }
    fs::copy(src, dst)?;
    let _ = fs::set_permissions(dst, meta.permissions());
    Ok(())
}

fn remove_any(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_symlink() || !m.is_dir() => fs::remove_file(path)?,
        Ok(_) => fs::remove_dir_all(path)?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(RetroError::Io(e)),
    }
    Ok(())
}

fn encode_trash_path(path: &Path) -> String {
    #[cfg(unix)]
    let bytes = {
        use std::os::unix::ffi::OsStrExt;
        path.as_os_str().as_bytes().to_vec()
    };
    #[cfg(not(unix))]
    let bytes = path.to_string_lossy().as_bytes().to_vec();

    let mut out = String::with_capacity(bytes.len());
    for b in bytes {
        let keep = b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.' | b'~');
        if keep {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn decode_trash_path(raw: &str) -> Option<PathBuf> {
    if raw.is_empty() {
        return None;
    }
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok()?;
            let val = u8::from_str_radix(hex, 16).ok()?;
            if val == 0 {
                return None;
            }
            out.push(val);
            i += 3;
            continue;
        }
        if bytes[i] == 0 {
            return None;
        }
        out.push(bytes[i]);
        i += 1;
    }
    if out.is_empty() {
        return None;
    }
    #[cfg(unix)]
    {
        use std::ffi::OsString;
        use std::os::unix::ffi::OsStringExt;
        Some(PathBuf::from(OsString::from_vec(out)))
    }
    #[cfg(not(unix))]
    {
        String::from_utf8(out).ok().map(PathBuf::from)
    }
}

fn parse_trashinfo(raw: &str, trash_root: &Path) -> Option<(PathBuf, String, u64)> {
    let mut in_section = false;
    let mut orig_path = None;
    let mut deletion_date = String::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            in_section = trimmed == "[Trash Info]";
            continue;
        }
        if !in_section {
            continue;
        }
        if let Some((k, v)) = trimmed.split_once('=') {
            match k.trim() {
                "Path" => {
                    let p = decode_trash_path(v.trim())?;
                    if p == Path::new(".") || p == Path::new("..") {
                        return None;
                    }
                    orig_path = Some(if p.is_absolute() {
                        p
                    } else {
                        trash_root.join(p)
                    });
                }
                "DeletionDate" => deletion_date = v.trim().to_string(),
                _ => {}
            }
        }
    }
    let path = orig_path?;
    let unix_secs = parse_iso_utc(&deletion_date);
    Some((path, deletion_date, unix_secs))
}

fn format_iso_utc(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let hour = rem / 3_600;
    let min = (rem % 3_600) / 60;
    let sec = rem % 60;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    format!("{year:04}-{m:02}-{d:02}T{hour:02}:{min:02}:{sec:02}")
}

fn parse_iso_utc(s: &str) -> u64 {
    let (date_part, time_part) = match s.split_once('T') {
        Some((d, t)) => (d, t),
        None => return 0,
    };
    let mut d_it = date_part.split('-');
    let Ok(year) = d_it.next().unwrap_or("").parse::<i64>() else {
        return 0;
    };
    let Ok(month) = d_it.next().unwrap_or("").parse::<u64>() else {
        return 0;
    };
    let Ok(day) = d_it.next().unwrap_or("").parse::<u64>() else {
        return 0;
    };
    let mut t_it = time_part.split(':');
    let hour = t_it.next().and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
    let min = t_it.next().and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
    let sec = t_it.next().and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return 0;
    }
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let mp = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + (doe as i64) - 719_468;
    if days < 0 {
        return 0;
    }
    (days as u64) * 86_400 + hour * 3_600 + min * 60 + sec
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use tempfile::TempDir;

    #[test]
    fn move_list_and_restore_roundtrip_handles_special_chars_and_collisions() {
        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let guard = SafetyGuard::new(&paths, &Config::default());

        let dir_a = paths.home.join("docs a");
        let dir_b = paths.home.join("docs b");
        std::fs::create_dir_all(&dir_a).unwrap();
        std::fs::create_dir_all(&dir_b).unwrap();
        let f1 = dir_a.join("My Report #1%20.txt");
        let f2 = dir_b.join("My Report #1%20.txt");
        std::fs::write(&f1, b"first report").unwrap();
        std::fs::write(&f2, b"second report").unwrap();

        let item1 = move_to_trash(&f1, &paths, &guard).unwrap();
        let item2 = move_to_trash(&f2, &paths, &guard).unwrap();
        assert!(!f1.exists() && !f2.exists());
        assert_ne!(item1.id, item2.id);
        assert!(item1.info_path.exists() && item2.info_path.exists());
        assert!(item1.data_path.exists() && item2.data_path.exists());

        let info_raw = std::fs::read_to_string(&item1.info_path).unwrap();
        assert!(info_raw.starts_with("[Trash Info]\n"));
        assert!(info_raw.contains("My%20Report%20%231%2520.txt"));
        assert!(info_raw.contains("DeletionDate="));

        let listed = list_trash(&paths).unwrap();
        assert_eq!(listed.len(), 2);
        let listed_1 = listed.iter().find(|i| i.id == item1.id).unwrap();
        assert_eq!(listed_1.original_path, f1);
        assert_eq!(listed_1.size_bytes, 12);

        let restored_path = restore_trash_item(listed_1, &paths, &guard).unwrap();
        assert_eq!(restored_path, f1);
        assert_eq!(std::fs::read(&f1).unwrap(), b"first report");
        assert!(!item1.info_path.exists() && !item1.data_path.exists());
        assert_eq!(list_trash(&paths).unwrap().len(), 1);
    }

    #[test]
    fn move_symlink_and_rejects_self_or_protected_paths() {
        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let guard = SafetyGuard::new(&paths, &Config::default());
        std::fs::create_dir_all(&paths.home).unwrap();

        let link = paths.home.join("dangling-link");
        std::os::unix::fs::symlink("/etc/passwd", &link).unwrap();
        let item = move_to_trash(&link, &paths, &guard).unwrap();
        assert!(item.is_symlink);
        assert!(std::fs::symlink_metadata(&link).is_err());
        assert!(
            std::fs::symlink_metadata(&item.data_path)
                .unwrap()
                .file_type()
                .is_symlink()
        );

        let trash_root = trash_dir(&paths);
        assert!(move_to_trash(&trash_root, &paths, &guard).is_err());
        assert!(move_to_trash(&item.data_path, &paths, &guard).is_err());
        std::fs::create_dir_all(paths.backup_dir()).unwrap();
        assert!(move_to_trash(&paths.backup_dir(), &paths, &guard).is_err());
        assert!(move_to_trash(Path::new("/etc"), &paths, &guard).is_err());
    }

    #[test]
    fn restore_refuses_existing_destination_and_symlink_escape() {
        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let guard = SafetyGuard::new(&paths, &Config::default());
        std::fs::create_dir_all(&paths.home).unwrap();

        let src = paths.home.join("note.txt");
        std::fs::write(&src, b"trashed copy").unwrap();
        let item = move_to_trash(&src, &paths, &guard).unwrap();

        // Destination collision must fail without overwriting newer file
        std::fs::write(&src, b"newer file").unwrap();
        assert!(restore_trash_item(&item, &paths, &guard).is_err());
        assert_eq!(std::fs::read(&src).unwrap(), b"newer file");
        assert!(item.data_path.exists());

        // Escaping parent symlink to /etc must be blocked cleanly
        let escape_dir = paths.home.join("escape");
        std::fs::create_dir_all(&escape_dir).unwrap();
        let victim = escape_dir.join("evil.txt");
        std::fs::write(&victim, b"x").unwrap();
        let escaped_item = move_to_trash(&victim, &paths, &guard).unwrap();
        std::fs::remove_dir(&escape_dir).unwrap();
        std::os::unix::fs::symlink("/etc", &escape_dir).unwrap();
        assert!(restore_trash_item(&escaped_item, &paths, &guard).is_err());
        assert!(escaped_item.data_path.exists());
    }

    #[test]
    fn delete_trash_item_and_empty_trash_remove_files_and_info() {
        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let guard = SafetyGuard::new(&paths, &Config::default());
        std::fs::create_dir_all(&paths.home).unwrap();

        let f1 = paths.home.join("a.bin");
        let d2 = paths.home.join("folder");
        std::fs::write(&f1, b"1234").unwrap();
        std::fs::create_dir_all(&d2).unwrap();
        std::fs::write(d2.join("b.bin"), b"56789").unwrap();

        let i1 = move_to_trash(&f1, &paths, &guard).unwrap();
        let i2 = move_to_trash(&d2, &paths, &guard).unwrap();
        assert_eq!(list_trash(&paths).unwrap().len(), 2);

        delete_trash_item(&i1, &guard).unwrap();
        assert!(!i1.data_path.exists() && !i1.info_path.exists());
        assert_eq!(list_trash(&paths).unwrap().len(), 1);

        let (count, bytes) = empty_trash(&paths, &guard).unwrap();
        assert_eq!(count, 1);
        assert!(bytes >= 5);
        assert!(list_trash(&paths).unwrap().is_empty());
        assert!(!i2.data_path.exists() && !i2.info_path.exists());
    }

    #[test]
    fn final_review_trash_traversal_canonical_self_utf8_and_special_files() {
        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let guard = SafetyGuard::new(&paths, &Config::default());
        std::fs::create_dir_all(&paths.home).unwrap();

        // 1. Traversal .trashinfo names ('..trashinfo' -> '.', '...trashinfo' -> '..'), empty Path=, malformed %ZZ
        let t_root = trash_dir(&paths);
        let files_dir = t_root.join("files");
        let info_dir = t_root.join("info");
        std::fs::create_dir_all(&files_dir).unwrap();
        std::fs::create_dir_all(&info_dir).unwrap();
        std::fs::write(
            info_dir.join("..trashinfo"),
            "[Trash Info]\nPath=/tmp/x\nDeletionDate=2026-12-08T00:00:00\n",
        )
        .unwrap();
        std::fs::write(
            info_dir.join("...trashinfo"),
            "[Trash Info]\nPath=/tmp/y\nDeletionDate=2026-12-08T00:00:00\n",
        )
        .unwrap();
        std::fs::write(
            info_dir.join("bad-hex.trashinfo"),
            "[Trash Info]\nPath=/tmp/%ZZbad\nDeletionDate=2026-12-08T00:00:00\n",
        )
        .unwrap();
        std::fs::write(files_dir.join("bad-hex"), b"data").unwrap();
        assert!(list_trash(&paths).unwrap().is_empty());

        let forged = TrashItem {
            id: ".".into(),
            data_path: files_dir.join("."),
            info_path: info_dir.join("..trashinfo"),
            original_path: paths.home.join("x"),
            deletion_date: String::new(),
            deleted_unix_secs: 0,
            size_bytes: 0,
            is_dir: true,
            is_symlink: false,
        };
        assert!(delete_trash_item(&forged, &guard).is_err());
        assert!(files_dir.exists());

        // 2. Canonical / symlinked alias pointing into Trash or backup_dir must be blocked
        let sym_cache = dir.path().join("cache-alias");
        std::fs::create_dir_all(paths.backup_dir()).unwrap();
        std::os::unix::fs::symlink(&paths.cache_dir, &sym_cache).unwrap();
        let aliased_backup = sym_cache.join("retro-uninstaller/backups");
        assert!(check_trashable(&aliased_backup, &paths, &guard).is_err());

        // 3. Non-ASCII UTF-8 filename roundtrip
        let utf_file = paths.home.join("résumé 日本語.txt");
        std::fs::write(&utf_file, b"utf8 ok").unwrap();
        let item = move_to_trash(&utf_file, &paths, &guard).unwrap();
        assert_eq!(list_trash(&paths).unwrap()[0].original_path, utf_file);
        restore_trash_item(&item, &paths, &guard).unwrap();
        assert_eq!(std::fs::read(&utf_file).unwrap(), b"utf8 ok");

        // 4. Special socket file is rejected instead of copied/blocked in copy_recursive_preserving_symlinks
        let sock_path = paths.home.join("test.sock");
        let _listener = std::os::unix::net::UnixListener::bind(&sock_path).unwrap();
        let dst_sock = files_dir.join("test.sock");
        assert!(copy_recursive_preserving_symlinks(&sock_path, &dst_sock).is_err());
    }
}
