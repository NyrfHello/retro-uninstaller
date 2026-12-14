use flate2::read::GzDecoder;
use std::collections::HashSet;
use std::fs::File;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};
use tar::{Archive, EntryType};

use crate::error::{Result, SmflError};
use crate::safety::SafetyGuard;

use super::create::{BackupManifest, MANIFEST_NAME, RestoreReport};
use super::manage::inspect_backup;

pub(super) fn map_archive_entry_dest(
    entry_path: &Path,
    manifest: &BackupManifest,
) -> Result<(usize, PathBuf)> {
    if entry_path.is_absolute() {
        return Err(SmflError::Restore(format!(
            "archive contains absolute entry path: {}",
            entry_path.display()
        )));
    }
    let mut comps = entry_path.components();
    let Some(Component::Normal(first)) = comps.next() else {
        return Err(SmflError::Restore("invalid archive entry path".into()));
    };
    if first != "items" {
        return Err(SmflError::Restore(format!(
            "unexpected archive root component in {}",
            entry_path.display()
        )));
    }
    let Some(Component::Normal(idx_os)) = comps.next() else {
        return Err(SmflError::Restore(
            "missing item index in archive path".into(),
        ));
    };
    let idx: usize = idx_os
        .to_str()
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| SmflError::Restore("invalid item index in archive path".into()))?;
    let base = manifest
        .entries
        .get(idx)
        .ok_or_else(|| SmflError::Restore(format!("unknown backup item index {idx}")))?;
    if base.archive_root != format!("items/{idx}") {
        return Err(SmflError::Restore(format!(
            "manifest archive_root '{}' does not match item index {idx}",
            base.archive_root
        )));
    }

    let mut dest = base.original_path.clone();
    for comp in comps {
        match comp {
            Component::Normal(seg) => dest.push(seg),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(SmflError::Restore(format!(
                    "unsafe path traversal component in archive entry {}",
                    entry_path.display()
                )));
            }
        }
    }
    Ok((idx, dest))
}

fn validate_archive_before_restore(
    archive_path: &Path,
    manifest: &BackupManifest,
    guard: &SafetyGuard,
) -> Result<()> {
    for entry in &manifest.entries {
        guard.check_restorable(&entry.original_path)?;
    }

    let file = File::open(archive_path)?;
    let dec = GzDecoder::new(file);
    let mut archive = Archive::new(dec);
    let mut virtual_symlinks: HashSet<PathBuf> = HashSet::new();

    for entry_res in archive.entries()? {
        let entry = entry_res?;
        let raw_path = entry.path()?.into_owned();
        if raw_path == Path::new(MANIFEST_NAME) {
            continue;
        }
        let (_, dest) = map_archive_entry_dest(&raw_path, manifest)?;
        guard.check_restorable(&dest)?;

        // Block writing through any symlink created earlier inside the archive
        for ancestor in dest.ancestors().skip(1) {
            if virtual_symlinks.contains(ancestor) {
                return Err(SmflError::SafetyViolation {
                    path: dest.clone(),
                    reason: format!(
                        "archive entry traverses symlink '{}' within archive",
                        ancestor.display()
                    ),
                });
            }
        }

        let kind = entry.header().entry_type();
        if kind == EntryType::Directory
            && let Ok(meta) = std::fs::symlink_metadata(&dest)
            && meta.file_type().is_symlink()
        {
            return Err(SmflError::SafetyViolation {
                path: dest,
                reason: "refusing to restore directory over existing symlink".into(),
            });
        }

        match kind {
            EntryType::Directory | EntryType::Regular | EntryType::Continuous => {}
            EntryType::Symlink => {
                let target = entry
                    .link_name()?
                    .ok_or_else(|| SmflError::Restore("symlink entry missing target".into()))?
                    .into_owned();
                if target.to_string_lossy().contains('\0') {
                    return Err(SmflError::Restore("symlink target contains NUL".into()));
                }
                guard.check_symlink_target(&dest, &target)?;
                virtual_symlinks.insert(dest);
            }
            other => {
                return Err(SmflError::Restore(format!(
                    "unsupported tar entry type {other:?} at {}",
                    raw_path.display()
                )));
            }
        }
    }

    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestoreConflictPolicy {
    ErrorOnCollision,
    Overwrite,
}

/// Lists destination paths on disk that already exist and would be overwritten by restoring
/// `archive_path`.
pub fn detect_restore_collisions(archive_path: &Path, guard: &SafetyGuard) -> Result<Vec<PathBuf>> {
    let manifest = inspect_backup(archive_path)?;
    validate_archive_before_restore(archive_path, &manifest, guard)?;

    let file = File::open(archive_path)?;
    let dec = GzDecoder::new(file);
    let mut archive = Archive::new(dec);
    let mut collisions = Vec::new();

    for entry_res in archive.entries()? {
        let entry = entry_res?;
        let raw_path = entry.path()?.into_owned();
        if raw_path == Path::new(MANIFEST_NAME) {
            continue;
        }
        let (_, dest) = map_archive_entry_dest(&raw_path, &manifest)?;
        guard.check_restorable(&dest)?;
        let kind = entry.header().entry_type();
        if let Ok(meta) = std::fs::symlink_metadata(&dest) {
            let collides = match kind {
                EntryType::Directory => !meta.is_dir(),
                EntryType::Regular | EntryType::Continuous | EntryType::Symlink => true,
                _ => false,
            };
            if collides && !collisions.contains(&dest) {
                collisions.push(dest);
            }
        }
    }
    collisions.sort();
    Ok(collisions)
}

pub fn restore_backup(
    archive_path: &Path,
    guard: &SafetyGuard,
    dry_run: bool,
) -> Result<RestoreReport> {
    restore_backup_with_policy(
        archive_path,
        guard,
        dry_run,
        RestoreConflictPolicy::ErrorOnCollision,
    )
}

pub fn restore_backup_with_policy(
    archive_path: &Path,
    guard: &SafetyGuard,
    dry_run: bool,
    policy: RestoreConflictPolicy,
) -> Result<RestoreReport> {
    let manifest = inspect_backup(archive_path)?;
    validate_archive_before_restore(archive_path, &manifest, guard)?;

    if dry_run {
        return Ok(RestoreReport {
            target: manifest.target,
            restored_paths: manifest
                .entries
                .into_iter()
                .map(|e| e.original_path)
                .collect(),
            dry_run: true,
        });
    }

    if policy == RestoreConflictPolicy::ErrorOnCollision {
        let collisions = detect_restore_collisions(archive_path, guard)?;
        if let Some(first) = collisions.first() {
            return Err(SmflError::Restore(format!(
                "{} existing destination path(s) would be overwritten (e.g. {})",
                collisions.len(),
                first.display()
            )));
        }
    }

    let file = File::open(archive_path)?;
    let dec = GzDecoder::new(file);
    let mut archive = Archive::new(dec);
    let mut deferred_dir_modes: Vec<(PathBuf, PathBuf, u32)> = Vec::new();

    for entry_res in archive.entries()? {
        let mut entry = entry_res?;
        let raw_path = entry.path()?.into_owned();
        if raw_path == Path::new(MANIFEST_NAME) {
            continue;
        }
        let (idx, dest) = map_archive_entry_dest(&raw_path, &manifest)?;
        let entry_root = &manifest.entries[idx].original_path;
        guard.check_restorable(&dest)?;

        let kind = entry.header().entry_type();
        let mode = entry.header().mode().ok();
        match kind {
            EntryType::Directory => {
                if let Ok(meta) = std::fs::symlink_metadata(&dest) {
                    if meta.file_type().is_symlink() {
                        return Err(SmflError::SafetyViolation {
                            path: dest,
                            reason: "refusing to restore directory over existing symlink".into(),
                        });
                    }
                    if !meta.is_dir() && policy == RestoreConflictPolicy::Overwrite {
                        remove_existing_dest(&dest, guard)?;
                    }
                }
                std::fs::create_dir_all(&dest)?;
                // Ensure owner write bit while unpacking child entries; real mode applied last.
                set_permissions_if_unix(&dest, 0o700);
                if let Some(m) = mode {
                    deferred_dir_modes.push((entry_root.clone(), dest, m));
                }
            }
            EntryType::Regular | EntryType::Continuous => {
                if let Some(parent) = dest.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                remove_existing_dest(&dest, guard)?;
                let mut out = File::create(&dest)?;
                std::io::copy(&mut entry, &mut out)?;
                if let Some(m) = mode {
                    set_permissions_if_unix(&dest, m);
                }
            }
            EntryType::Symlink => {
                let target = entry
                    .link_name()?
                    .ok_or_else(|| SmflError::Restore("symlink entry missing target".into()))?
                    .into_owned();
                if let Some(parent) = dest.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                remove_existing_dest(&dest, guard)?;
                #[cfg(unix)]
                std::os::unix::fs::symlink(&target, &dest)?;
            }
            other => {
                return Err(SmflError::Restore(format!(
                    "unsupported tar entry type {other:?} at {}",
                    raw_path.display()
                )));
            }
        }
    }

    // Apply directory modes deepest-first so read-only parent dirs don't lock children
    for (entry_root, dir_path, mode) in deferred_dir_modes.into_iter().rev() {
        if has_no_symlink_within_root(&entry_root, &dir_path) {
            set_permissions_if_unix(&dir_path, mode);
        }
    }

    Ok(RestoreReport {
        target: manifest.target,
        restored_paths: manifest
            .entries
            .into_iter()
            .map(|e| e.original_path)
            .collect(),
        dry_run: false,
    })
}

fn remove_existing_dest(dest: &Path, guard: &SafetyGuard) -> Result<()> {
    if let Ok(meta) = std::fs::symlink_metadata(dest) {
        if meta.is_dir() && !meta.file_type().is_symlink() {
            guard.safe_remove(dest)?;
        } else {
            std::fs::remove_file(dest)?;
        }
    }
    Ok(())
}

fn has_no_symlink_within_root(entry_root: &Path, dir_path: &Path) -> bool {
    let mut cur = dir_path;
    loop {
        let Ok(meta) = std::fs::symlink_metadata(cur) else {
            return false;
        };
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return false;
        }
        if cur == entry_root {
            return true;
        }
        let Some(parent) = cur.parent() else {
            return false;
        };
        cur = parent;
    }
}

fn set_permissions_if_unix(path: &Path, mode: u32) {
    #[cfg(unix)]
    {
        let perms = std::fs::Permissions::from_mode(mode & 0o7777);
        let _ = std::fs::set_permissions(path, perms);
    }
    #[cfg(not(unix))]
    let _ = (path, mode);
}
