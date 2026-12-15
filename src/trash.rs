mod fs_ops;
mod trashinfo;

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::disktree::size::path_size;
use crate::error::{Result, SmflError};
use crate::paths::SystemPaths;
use crate::safety::SafetyGuard;

use fs_ops::{
    canonical_preserving_leaf, move_entry_preserving_symlinks, paths_overlap,
    remove_reserved_placeholder, reserve_trash_slot, resolve_existing_prefix,
    validate_trash_item_paths,
};
use trashinfo::{encode_trash_path, format_iso_utc, is_valid_trash_id, parse_trashinfo};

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
            return Err(SmflError::SafetyViolation {
                path: target.to_path_buf(),
                reason: "cannot move Trash directory or trashed items into Trash".into(),
            });
        }
    }
    for bv in &backup_variants {
        if paths_overlap(&norm_target, bv) || paths_overlap(&canon_target, bv) {
            return Err(SmflError::SafetyViolation {
                path: target.to_path_buf(),
                reason: "cannot trash rollback backups from Trash action".into(),
            });
        }
    }
    Ok(())
}

pub(crate) fn sort_trash_items(items: &mut [TrashItem]) {
    items.sort_by(|a, b| {
        b.deleted_unix_secs
            .cmp(&a.deleted_unix_secs)
            .then_with(|| b.size_bytes.cmp(&a.size_bytes))
            .then_with(|| a.id.cmp(&b.id))
    });
}

/// Moves `target` to FreeDesktop Trash (`$XDG_DATA_HOME/Trash/{files,info}`) cleanly without compression.
pub fn move_to_trash(target: &Path, paths: &SystemPaths, guard: &SafetyGuard) -> Result<TrashItem> {
    check_trashable(target, paths, guard)?;
    let abs_target = if target.is_relative() {
        std::env::current_dir()?.join(target)
    } else {
        target.to_path_buf()
    };
    let norm_target = crate::safety::normalize_lexical(&abs_target).ok_or_else(|| {
        SmflError::InvalidTarget(format!("cannot normalize path '{}'", target.display()))
    })?;
    if !norm_target.is_absolute() {
        return Err(SmflError::InvalidTarget(format!(
            "trash path must resolve to an absolute path: {}",
            target.display()
        )));
    }
    let trash_root = trash_dir(paths);

    let meta = fs::symlink_metadata(&norm_target)?;
    let is_symlink = meta.file_type().is_symlink();
    let is_dir = !is_symlink && meta.is_dir();
    let size_bytes = path_size(&norm_target);

    let files_dir = trash_root.join("files");
    let info_dir = trash_root.join("info");
    fs::create_dir_all(&files_dir)?;
    fs::create_dir_all(&info_dir)?;

    let base_name = norm_target
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty() && *n != "." && *n != "..")
        .unwrap_or("item");

    let now_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let deletion_date = format_iso_utc(now_secs);
    let encoded_path = encode_trash_path(&norm_target);
    let info_body = format!("[Trash Info]\nPath={encoded_path}\nDeletionDate={deletion_date}\n");

    let (id, data_path, info_path, mut info_file) =
        reserve_trash_slot(&files_dir, &info_dir, base_name, is_dir)?;

    if let Err(err) = info_file.write_all(info_body.as_bytes()) {
        drop(info_file);
        let _ = fs::remove_file(&info_path);
        remove_reserved_placeholder(&data_path, is_dir);
        return Err(SmflError::Io(err));
    }
    drop(info_file);

    if let Err(err) = move_entry_preserving_symlinks(&norm_target, &data_path, Some(guard)) {
        let _ = fs::remove_file(&info_path);
        remove_reserved_placeholder(&data_path, is_dir);
        return Err(err);
    }

    Ok(TrashItem {
        id,
        data_path,
        info_path,
        original_path: norm_target,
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

    sort_trash_items(&mut out);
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
        return Err(SmflError::NotFound(format!(
            "Trashed item '{}' no longer exists",
            item.data_path.display()
        )));
    }

    guard.check_restorable(&item.original_path)?;
    if fs::symlink_metadata(&item.original_path).is_ok() {
        return Err(SmflError::Restore(format!(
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
    if fs::symlink_metadata(&item.info_path).is_ok() {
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

#[cfg(test)]
mod tests;
