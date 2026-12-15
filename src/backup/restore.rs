use flate2::read::GzDecoder;
use std::collections::HashSet;
use std::fs::{File, OpenOptions};
use std::io::{Seek, SeekFrom};
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use tar::{Archive, EntryType};

use crate::error::{Result, SmflError};
use crate::safety::SafetyGuard;

use super::create::{BackupManifest, MANIFEST_NAME, RestoreReport, parse_manifest_from_entry};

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
    let Some(std::path::Component::Normal(first)) = comps.next() else {
        return Err(SmflError::Restore("invalid archive entry path".into()));
    };
    if first != "items" {
        return Err(SmflError::Restore(format!(
            "unexpected archive root component in {}",
            entry_path.display()
        )));
    }
    let Some(std::path::Component::Normal(idx_os)) = comps.next() else {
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
            std::path::Component::Normal(seg) => dest.push(seg),
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir
            | std::path::Component::RootDir
            | std::path::Component::Prefix(_) => {
                return Err(SmflError::Restore(format!(
                    "unsafe path traversal component in archive entry {}",
                    entry_path.display()
                )));
            }
        }
    }
    Ok((idx, dest))
}

pub struct PreparedRestore {
    pub manifest: BackupManifest,
    pub collisions: Vec<PathBuf>,
    file: File,
}

fn open_verified_archive(archive_path: &Path) -> Result<File> {
    let meta = match std::fs::symlink_metadata(archive_path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(SmflError::NotFound(format!(
                "backup archive not found: {}",
                archive_path.display()
            )));
        }
        Err(e) => return Err(SmflError::Io(e)),
    };
    if meta.file_type().is_symlink() {
        return Err(SmflError::SafetyViolation {
            path: archive_path.to_path_buf(),
            reason: "refusing to restore from symlink archive path".into(),
        });
    }
    if meta.is_dir() {
        return Err(SmflError::InvalidTarget(format!(
            "'{}' is a directory; expected a .tar.gz rollback archive",
            archive_path.display()
        )));
    }
    if !meta.is_file() {
        return Err(SmflError::InvalidTarget(format!(
            "'{}' is not a regular .tar.gz rollback archive",
            archive_path.display()
        )));
    }
    Ok(File::open(archive_path)?)
}

fn validate_and_collect_entry<R: std::io::Read>(
    entry: &tar::Entry<'_, R>,
    raw_path: &Path,
    manifest: &BackupManifest,
    guard: &SafetyGuard,
    virtual_symlinks: &mut HashSet<PathBuf>,
    collisions: &mut Vec<PathBuf>,
) -> Result<()> {
    let (idx, dest) = map_archive_entry_dest(raw_path, manifest)?;
    let entry_root = &manifest.entries[idx].original_path;
    guard.check_restorable(&dest)?;

    // Block writing through any symlink created earlier inside the archive or already on disk.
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
        if ancestor.starts_with(entry_root)
            && std::fs::symlink_metadata(ancestor).is_ok_and(|m| m.file_type().is_symlink())
        {
            return Err(SmflError::SafetyViolation {
                path: dest.clone(),
                reason: format!(
                    "existing symlink '{}' blocks safe restore path",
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
            virtual_symlinks.insert(dest.clone());
        }
        other => {
            return Err(SmflError::Restore(format!(
                "unsupported tar entry type {other:?} at {}",
                raw_path.display()
            )));
        }
    }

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
    Ok(())
}

fn inspect_validate_and_collisions(
    file: &mut File,
    guard: &SafetyGuard,
) -> Result<(BackupManifest, Vec<PathBuf>)> {
    file.seek(SeekFrom::Start(0))?;
    let mut manifest: Option<BackupManifest> = None;
    let mut need_second_pass = false;
    let mut collisions = Vec::new();
    {
        let dec = GzDecoder::new(&*file);
        let mut archive = Archive::new(dec);
        let mut virtual_symlinks: HashSet<PathBuf> = HashSet::new();
        for entry_res in archive.entries()? {
            let entry = entry_res?;
            let raw_path = entry.path()?.into_owned();
            if raw_path == Path::new(MANIFEST_NAME) {
                if manifest.is_none() {
                    let m = parse_manifest_from_entry(entry)?;
                    for me in &m.entries {
                        guard.check_restorable(&me.original_path)?;
                    }
                    manifest = Some(m);
                }
                continue;
            }
            let Some(ref m) = manifest else {
                need_second_pass = true;
                break;
            };
            validate_and_collect_entry(
                &entry,
                &raw_path,
                m,
                guard,
                &mut virtual_symlinks,
                &mut collisions,
            )?;
        }
    }

    if !need_second_pass {
        let m = manifest.ok_or_else(|| {
            SmflError::Restore("backup archive is missing .smfl-manifest.json".into())
        })?;
        collisions.sort();
        return Ok((m, collisions));
    }

    file.seek(SeekFrom::Start(0))?;
    let m = {
        let dec = GzDecoder::new(&*file);
        let mut archive = Archive::new(dec);
        let mut found = None;
        for entry_res in archive.entries()? {
            let entry = entry_res?;
            if entry.path()?.as_ref() == Path::new(MANIFEST_NAME) {
                found = Some(parse_manifest_from_entry(entry)?);
                break;
            }
        }
        found.ok_or_else(|| {
            SmflError::Restore("backup archive is missing .smfl-manifest.json".into())
        })?
    };
    for me in &m.entries {
        guard.check_restorable(&me.original_path)?;
    }

    file.seek(SeekFrom::Start(0))?;
    collisions.clear();
    let mut virtual_symlinks: HashSet<PathBuf> = HashSet::new();
    {
        let dec = GzDecoder::new(&*file);
        let mut archive = Archive::new(dec);
        for entry_res in archive.entries()? {
            let entry = entry_res?;
            let raw_path = entry.path()?.into_owned();
            if raw_path == Path::new(MANIFEST_NAME) {
                continue;
            }
            validate_and_collect_entry(
                &entry,
                &raw_path,
                &m,
                guard,
                &mut virtual_symlinks,
                &mut collisions,
            )?;
        }
    }
    collisions.sort();
    Ok((m, collisions))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestoreConflictPolicy {
    ErrorOnCollision,
    Overwrite,
}

/// Validates `archive_path` and collects its manifest and existing destination collisions in a single pass.
pub fn prepare_restore(archive_path: &Path, guard: &SafetyGuard) -> Result<PreparedRestore> {
    let mut file = open_verified_archive(archive_path)?;
    let (manifest, collisions) = inspect_validate_and_collisions(&mut file, guard)?;
    Ok(PreparedRestore {
        manifest,
        collisions,
        file,
    })
}

/// Lists destination paths on disk that already exist and would be overwritten by restoring
/// `archive_path`.
pub fn detect_restore_collisions(archive_path: &Path, guard: &SafetyGuard) -> Result<Vec<PathBuf>> {
    Ok(prepare_restore(archive_path, guard)?.collisions)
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
    let prepared = prepare_restore(archive_path, guard)?;

    if dry_run {
        return Ok(RestoreReport {
            target: prepared.manifest.target,
            restored_paths: prepared
                .manifest
                .entries
                .into_iter()
                .map(|e| e.original_path)
                .collect(),
            dry_run: true,
        });
    }

    restore_prepared(prepared, guard, policy)
}

/// Extracts a previously validated `PreparedRestore` without re-reading or re-validating the archive.
pub fn restore_prepared(
    mut prepared: PreparedRestore,
    guard: &SafetyGuard,
    policy: RestoreConflictPolicy,
) -> Result<RestoreReport> {
    if policy == RestoreConflictPolicy::ErrorOnCollision
        && let Some(first) = prepared.collisions.first()
    {
        return Err(SmflError::Restore(format!(
            "{} existing destination path(s) would be overwritten (e.g. {})",
            prepared.collisions.len(),
            first.display()
        )));
    }

    let manifest = prepared.manifest;
    prepared.file.seek(SeekFrom::Start(0))?;
    let dec = GzDecoder::new(prepared.file);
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
                if dest != *entry_root
                    && let Some(parent) = dest.parent()
                {
                    ensure_parent_chain_within_root(entry_root, parent)?;
                } else if let Some(parent) = dest.parent()
                    && std::fs::symlink_metadata(parent).is_err()
                {
                    std::fs::create_dir_all(parent)?;
                }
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
                if std::fs::symlink_metadata(&dest).is_err() {
                    std::fs::create_dir(&dest)?;
                }
                if !has_no_symlink_within_root(entry_root, &dest) {
                    return Err(SmflError::SafetyViolation {
                        path: dest,
                        reason: "symlink detected along restored directory chain".into(),
                    });
                }
                // Ensure owner write bit while unpacking child entries; real mode applied last.
                set_permissions_if_unix(&dest, 0o700);
                if let Some(m) = mode {
                    deferred_dir_modes.push((entry_root.clone(), dest, m));
                }
            }
            EntryType::Regular | EntryType::Continuous => {
                if let Some(parent) = dest.parent() {
                    ensure_parent_chain_within_root(entry_root, parent)?;
                }
                remove_existing_dest(&dest, guard)?;
                let mut out = OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&dest)?;
                std::io::copy(&mut entry, &mut out)?;
                if let Some(m) = mode {
                    set_file_permissions_if_unix(&out, m);
                }
            }
            EntryType::Symlink => {
                let target = entry
                    .link_name()?
                    .ok_or_else(|| SmflError::Restore("symlink entry missing target".into()))?
                    .into_owned();
                if target.to_string_lossy().contains('\0') {
                    return Err(SmflError::Restore("symlink target contains NUL".into()));
                }
                guard.check_symlink_target(&dest, &target)?;
                if let Some(parent) = dest.parent() {
                    ensure_parent_chain_within_root(entry_root, parent)?;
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

fn ensure_parent_chain_within_root(entry_root: &Path, parent: &Path) -> Result<()> {
    if !parent.starts_with(entry_root) {
        if std::fs::symlink_metadata(parent).is_err() {
            std::fs::create_dir_all(parent)?;
        }
        return Ok(());
    }
    match std::fs::symlink_metadata(entry_root) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(SmflError::SafetyViolation {
                    path: entry_root.to_path_buf(),
                    reason: "refusing to restore through non-directory or symlink root".into(),
                });
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            std::fs::create_dir_all(entry_root)?;
        }
        Err(e) => return Err(SmflError::Io(e)),
    }
    let rel = parent
        .strip_prefix(entry_root)
        .map_err(|e| SmflError::Restore(e.to_string()))?;
    let mut cur = entry_root.to_path_buf();
    for comp in rel.components() {
        cur.push(comp);
        match std::fs::symlink_metadata(&cur) {
            Ok(meta) => {
                if meta.file_type().is_symlink() || !meta.is_dir() {
                    return Err(SmflError::SafetyViolation {
                        path: cur,
                        reason: "refusing to restore through symlink or non-directory parent"
                            .into(),
                    });
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                std::fs::create_dir(&cur)?;
            }
            Err(e) => return Err(SmflError::Io(e)),
        }
    }
    if !has_no_symlink_within_root(entry_root, parent) {
        return Err(SmflError::SafetyViolation {
            path: parent.to_path_buf(),
            reason: "symlink detected along restore parent chain".into(),
        });
    }
    Ok(())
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

fn set_file_permissions_if_unix(file: &File, mode: u32) {
    #[cfg(unix)]
    {
        let perms = std::fs::Permissions::from_mode(mode & 0o7777);
        let _ = file.set_permissions(perms);
    }
    #[cfg(not(unix))]
    let _ = (file, mode);
}
