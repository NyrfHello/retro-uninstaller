use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs::File;
use std::io::Read;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use tar::{Archive, Builder, EntryType, Header};
use walkdir::WalkDir;

use crate::error::{Result, RetroError};
use crate::paths::SystemPaths;
use crate::safety::{SafetyGuard, normalize_lexical};

pub const MANIFEST_NAME: &str = ".retro-manifest.json";
const MAX_MANIFEST_BYTES: u64 = 10 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BackupEntry {
    pub archive_root: String,
    pub original_path: PathBuf,
    pub is_dir: bool,
    pub is_symlink: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BackupManifest {
    pub version: u32,
    pub target: String,
    pub created_unix_secs: u64,
    pub entries: Vec<BackupEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestoreReport {
    pub target: String,
    pub restored_paths: Vec<PathBuf>,
    pub dry_run: bool,
}

fn sanitize_filename_part(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('.');
    if trimmed.is_empty() {
        "backup".to_string()
    } else {
        trimmed.to_string()
    }
}

fn unique_archive_path(dir: &Path, target: &str, ts: u64) -> PathBuf {
    let base = sanitize_filename_part(target);
    let first = dir.join(format!("{base}-{ts}.tar.gz"));
    if !first.exists() {
        return first;
    }
    for n in 1..1000u32 {
        let candidate = dir.join(format!("{base}-{ts}-{n}.tar.gz"));
        if !candidate.exists() {
            return candidate;
        }
    }
    dir.join(format!("{base}-{ts}-{}.tar.gz", std::process::id()))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackupOutcome {
    Created(PathBuf),
    SkippedSelfContained,
}

/// Returns true if deleting any path in `targets` would remove `paths.backup_dir()`.
pub fn targets_overlap_backup_dir(targets: &[PathBuf], paths: &SystemPaths) -> bool {
    let backup_dir = paths.backup_dir();
    let backup_lex = normalize_lexical(&backup_dir).unwrap_or_else(|| backup_dir.clone());
    let backup_canon = std::fs::canonicalize(&backup_lex).ok();

    targets.iter().any(|target| {
        let target_lex = normalize_lexical(target).unwrap_or_else(|| target.clone());
        if backup_lex.starts_with(&target_lex) {
            return true;
        }
        let target_is_symlink =
            std::fs::symlink_metadata(target).is_ok_and(|m| m.file_type().is_symlink());
        if !target_is_symlink
            && let Some(ref b_canon) = backup_canon
            && let Ok(t_canon) = std::fs::canonicalize(&target_lex)
        {
            return b_canon.starts_with(&t_canon);
        }
        false
    })
}

/// Creates a rollback backup unless `source_paths` contains `paths.backup_dir()`.
pub fn create_backup_checked(
    target: &str,
    source_paths: &[PathBuf],
    paths: &SystemPaths,
) -> Result<BackupOutcome> {
    if targets_overlap_backup_dir(source_paths, paths) {
        return Ok(BackupOutcome::SkippedSelfContained);
    }
    create_backup(target, source_paths, paths).map(BackupOutcome::Created)
}

fn append_directory_filtered<W: std::io::Write>(
    builder: &mut Builder<W>,
    archive_root: &str,
    src_dir: &Path,
    archive_path: &Path,
    backup_dir: &Path,
) -> Result<()> {
    let archive_canon = std::fs::canonicalize(archive_path).ok();
    let backup_canon = std::fs::canonicalize(backup_dir).ok();
    let src_canon = std::fs::canonicalize(src_dir).ok();
    let walk_root = src_canon.as_deref().unwrap_or(src_dir);
    let skip_backup_dir =
        src_dir != backup_dir && backup_canon.as_deref().is_none_or(|b| walk_root != b);

    for entry_res in WalkDir::new(walk_root)
        .follow_links(false)
        .into_iter()
        .filter_entry(|e| {
            let p = e.path();
            let is_archive = p == archive_path || archive_canon.as_deref().is_some_and(|c| p == c);
            let is_backup_dir = skip_backup_dir
                && (p == backup_dir || backup_canon.as_deref().is_some_and(|c| p == c));
            !is_archive && !is_backup_dir
        })
    {
        let entry = match entry_res {
            Ok(e) => e,
            Err(err) => return Err(RetroError::Backup(err.to_string())),
        };
        let path = entry.path();
        let meta = match std::fs::symlink_metadata(path) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(RetroError::Io(e)),
        };
        let ft = meta.file_type();
        if !(ft.is_dir() || ft.is_file() || ft.is_symlink()) {
            // Skip sockets / FIFOs / device nodes safely
            continue;
        }
        let rel = path
            .strip_prefix(walk_root)
            .map_err(|e| RetroError::Backup(e.to_string()))?;
        let archive_path_in_tar = if rel.as_os_str().is_empty() {
            PathBuf::from(archive_root)
        } else {
            Path::new(archive_root).join(rel)
        };
        builder.append_path_with_name(path, &archive_path_in_tar)?;
    }
    Ok(())
}

pub fn create_backup(
    target: &str,
    source_paths: &[PathBuf],
    paths: &SystemPaths,
) -> Result<PathBuf> {
    let mut items = Vec::new();
    for src in source_paths {
        let meta = match std::fs::symlink_metadata(src) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(RetroError::Io(e)),
        };
        let ft = meta.file_type();
        if !(ft.is_dir() || ft.is_file() || ft.is_symlink()) {
            continue;
        }
        let item_idx = items.len();
        let is_symlink = ft.is_symlink();
        let is_dir = !is_symlink && meta.is_dir();
        items.push((
            src.clone(),
            BackupEntry {
                archive_root: format!("items/{item_idx}"),
                original_path: src.clone(),
                is_dir,
                is_symlink,
            },
        ));
    }

    if items.is_empty() {
        return Err(RetroError::Backup(
            "no existing paths available to back up".into(),
        ));
    }

    let backup_dir = paths.backup_dir();
    std::fs::create_dir_all(&backup_dir)?;

    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let archive_path = unique_archive_path(&backup_dir, target, ts);

    let write_res = write_backup_archive(&archive_path, &backup_dir, target, ts, &items);
    if write_res.is_err() {
        let _ = std::fs::remove_file(&archive_path);
    }
    write_res?;
    Ok(archive_path)
}

fn write_backup_archive(
    archive_path: &Path,
    backup_dir: &Path,
    target: &str,
    ts: u64,
    items: &[(PathBuf, BackupEntry)],
) -> Result<()> {
    let file = File::create(archive_path)?;
    let enc = GzEncoder::new(file, Compression::default());
    let mut builder = Builder::new(enc);
    builder.follow_symlinks(false);

    let manifest = BackupManifest {
        version: 1,
        target: target.to_string(),
        created_unix_secs: ts,
        entries: items.iter().map(|(_, e)| e.clone()).collect(),
    };
    let manifest_bytes = serde_json::to_vec_pretty(&manifest)
        .map_err(|e| RetroError::Backup(format!("failed to serialize manifest: {e}")))?;

    let mut header = Header::new_gnu();
    header.set_size(manifest_bytes.len() as u64);
    header.set_mode(0o644);
    header.set_mtime(ts);
    header.set_cksum();
    builder.append_data(&mut header, MANIFEST_NAME, manifest_bytes.as_slice())?;

    for (src, entry) in items {
        if entry.is_dir {
            append_directory_filtered(
                &mut builder,
                &entry.archive_root,
                src,
                archive_path,
                backup_dir,
            )?;
        } else {
            builder.append_path_with_name(src, &entry.archive_root)?;
        }
    }

    let enc = builder.into_inner()?;
    enc.finish()?;
    Ok(())
}

pub fn inspect_backup(archive_path: &Path) -> Result<BackupManifest> {
    if !archive_path.exists() {
        return Err(RetroError::NotFound(format!(
            "backup archive not found: {}",
            archive_path.display()
        )));
    }
    let file = File::open(archive_path)?;
    let dec = GzDecoder::new(file);
    let mut archive = Archive::new(dec);

    for entry_res in archive.entries()? {
        let entry = entry_res?;
        let path = entry.path()?;
        if path.as_ref() == Path::new(MANIFEST_NAME) {
            let mut buf = Vec::new();
            entry.take(MAX_MANIFEST_BYTES + 1).read_to_end(&mut buf)?;
            if buf.len() as u64 > MAX_MANIFEST_BYTES {
                return Err(RetroError::Restore(
                    "backup manifest exceeds maximum allowed size".into(),
                ));
            }
            let manifest: BackupManifest = serde_json::from_slice(&buf)
                .map_err(|e| RetroError::Restore(format!("invalid backup manifest: {e}")))?;
            if manifest.version != 1 {
                return Err(RetroError::Restore(format!(
                    "unsupported backup manifest version {}",
                    manifest.version
                )));
            }
            return Ok(manifest);
        }
    }

    Err(RetroError::Restore(
        "backup archive is missing .retro-manifest.json".into(),
    ))
}

fn map_archive_entry_dest(
    entry_path: &Path,
    manifest: &BackupManifest,
) -> Result<(usize, PathBuf)> {
    if entry_path.is_absolute() {
        return Err(RetroError::Restore(format!(
            "archive contains absolute entry path: {}",
            entry_path.display()
        )));
    }
    let mut comps = entry_path.components();
    let Some(Component::Normal(first)) = comps.next() else {
        return Err(RetroError::Restore("invalid archive entry path".into()));
    };
    if first != "items" {
        return Err(RetroError::Restore(format!(
            "unexpected archive root component in {}",
            entry_path.display()
        )));
    }
    let Some(Component::Normal(idx_os)) = comps.next() else {
        return Err(RetroError::Restore(
            "missing item index in archive path".into(),
        ));
    };
    let idx: usize = idx_os
        .to_str()
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| RetroError::Restore("invalid item index in archive path".into()))?;
    let base = manifest
        .entries
        .get(idx)
        .ok_or_else(|| RetroError::Restore(format!("unknown backup item index {idx}")))?;
    if base.archive_root != format!("items/{idx}") {
        return Err(RetroError::Restore(format!(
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
                return Err(RetroError::Restore(format!(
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
                return Err(RetroError::SafetyViolation {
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
            return Err(RetroError::SafetyViolation {
                path: dest,
                reason: "refusing to restore directory over existing symlink".into(),
            });
        }

        match kind {
            EntryType::Directory | EntryType::Regular | EntryType::Continuous => {}
            EntryType::Symlink => {
                let target = entry
                    .link_name()?
                    .ok_or_else(|| RetroError::Restore("symlink entry missing target".into()))?
                    .into_owned();
                if target.to_string_lossy().contains('\0') {
                    return Err(RetroError::Restore("symlink target contains NUL".into()));
                }
                guard.check_symlink_target(&dest, &target)?;
                virtual_symlinks.insert(dest);
            }
            other => {
                return Err(RetroError::Restore(format!(
                    "unsupported tar entry type {other:?} at {}",
                    raw_path.display()
                )));
            }
        }
    }

    Ok(())
}

pub fn restore_backup(
    archive_path: &Path,
    guard: &SafetyGuard,
    dry_run: bool,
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

    let file = File::open(archive_path)?;
    let dec = GzDecoder::new(file);
    let mut archive = Archive::new(dec);
    let mut deferred_dir_modes: Vec<(PathBuf, u32)> = Vec::new();

    for entry_res in archive.entries()? {
        let mut entry = entry_res?;
        let raw_path = entry.path()?.into_owned();
        if raw_path == Path::new(MANIFEST_NAME) {
            continue;
        }
        let (_, dest) = map_archive_entry_dest(&raw_path, &manifest)?;
        guard.check_restorable(&dest)?;

        let kind = entry.header().entry_type();
        let mode = entry.header().mode().ok();
        match kind {
            EntryType::Directory => {
                if let Ok(meta) = std::fs::symlink_metadata(&dest)
                    && meta.file_type().is_symlink()
                {
                    return Err(RetroError::SafetyViolation {
                        path: dest,
                        reason: "refusing to restore directory over existing symlink".into(),
                    });
                }
                std::fs::create_dir_all(&dest)?;
                // Ensure owner write bit while unpacking child entries; real mode applied last.
                set_permissions_if_unix(&dest, 0o700);
                if let Some(m) = mode {
                    deferred_dir_modes.push((dest, m));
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
                    .ok_or_else(|| RetroError::Restore("symlink entry missing target".into()))?
                    .into_owned();
                if let Some(parent) = dest.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                remove_existing_dest(&dest, guard)?;
                #[cfg(unix)]
                std::os::unix::fs::symlink(&target, &dest)?;
            }
            other => {
                return Err(RetroError::Restore(format!(
                    "unsupported tar entry type {other:?} at {}",
                    raw_path.display()
                )));
            }
        }
    }

    // Apply directory modes deepest-first so read-only parent dirs don't lock children
    for (dir_path, mode) in deferred_dir_modes.into_iter().rev() {
        set_permissions_if_unix(&dir_path, mode);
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

fn set_permissions_if_unix(path: &Path, mode: u32) {
    #[cfg(unix)]
    {
        let perms = std::fs::Permissions::from_mode(mode & 0o7777);
        let _ = std::fs::set_permissions(path, perms);
    }
    #[cfg(not(unix))]
    let _ = (path, mode);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use std::os::unix::fs::symlink;
    use tempfile::TempDir;

    #[test]
    fn roundtrip_backup_and_restore_preserves_nested_files_and_symlinks() {
        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let cfg = Config::default();
        let guard = SafetyGuard::new(&paths, &cfg);

        let app_cfg = paths.config_dir.join("discord");
        let app_cache = paths.cache_dir.join("discord");
        std::fs::create_dir_all(app_cfg.join("nested")).unwrap();
        std::fs::create_dir_all(&app_cache).unwrap();

        let cfg_file = app_cfg.join("nested/settings.json");
        let cache_file = app_cache.join("blob.bin");
        let link_path = app_cfg.join("current.json");
        std::fs::write(&cfg_file, r#"{"theme":"retro"}"#).unwrap();
        std::fs::write(&cache_file, b"cached-data").unwrap();
        symlink("nested/settings.json", &link_path).unwrap();

        let archive =
            create_backup("discord", &[app_cfg.clone(), app_cache.clone()], &paths).unwrap();
        assert!(archive.exists());
        assert!(archive.starts_with(paths.backup_dir()));

        let manifest = inspect_backup(&archive).unwrap();
        assert_eq!(manifest.target, "discord");
        assert_eq!(manifest.entries.len(), 2);

        // Simulate purge
        guard.safe_remove(&app_cfg).unwrap();
        guard.safe_remove(&app_cache).unwrap();
        assert!(!cfg_file.exists());
        assert!(!cache_file.exists());

        // Dry-run restore makes no disk edits
        let dry = restore_backup(&archive, &guard, true).unwrap();
        assert!(dry.dry_run);
        assert!(!cfg_file.exists());

        // Real restore brings everything back including symlink
        let real = restore_backup(&archive, &guard, false).unwrap();
        assert!(!real.dry_run);
        assert_eq!(
            std::fs::read_to_string(&cfg_file).unwrap(),
            r#"{"theme":"retro"}"#
        );
        assert_eq!(std::fs::read(&cache_file).unwrap(), b"cached-data");
        assert!(
            std::fs::symlink_metadata(&link_path)
                .unwrap()
                .file_type()
                .is_symlink()
        );
    }

    #[test]
    fn restore_blocks_malicious_manifest_targeting_protected_paths() {
        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let guard = SafetyGuard::new(&paths, &Config::default());

        let evil_tar = dir.path().join("evil.tar.gz");
        let file = File::create(&evil_tar).unwrap();
        let enc = GzEncoder::new(file, Compression::default());
        let mut builder = Builder::new(enc);

        let manifest = BackupManifest {
            version: 1,
            target: "evil".into(),
            created_unix_secs: 0,
            entries: vec![BackupEntry {
                archive_root: "items/0".into(),
                original_path: PathBuf::from("/etc/passwd"),
                is_dir: false,
                is_symlink: false,
            }],
        };
        let manifest_bytes = serde_json::to_vec(&manifest).unwrap();
        let mut header = Header::new_gnu();
        header.set_size(manifest_bytes.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        builder
            .append_data(&mut header, MANIFEST_NAME, manifest_bytes.as_slice())
            .unwrap();

        let payload = b"pwned";
        let mut p_hdr = Header::new_gnu();
        p_hdr.set_size(payload.len() as u64);
        p_hdr.set_mode(0o644);
        p_hdr.set_cksum();
        builder
            .append_data(&mut p_hdr, "items/0", payload.as_slice())
            .unwrap();

        let enc = builder.into_inner().unwrap();
        enc.finish().unwrap();

        let err = restore_backup(&evil_tar, &guard, false).unwrap_err();
        assert!(matches!(err, RetroError::SafetyViolation { .. }));
    }

    #[test]
    fn map_archive_entry_dest_rejects_traversal_and_unknown_indices() {
        let manifest = BackupManifest {
            version: 1,
            target: "app".into(),
            created_unix_secs: 0,
            entries: vec![BackupEntry {
                archive_root: "items/0".into(),
                original_path: PathBuf::from("/tmp/app"),
                is_dir: true,
                is_symlink: false,
            }],
        };

        assert!(map_archive_entry_dest(Path::new("/etc/passwd"), &manifest).is_err());
        assert!(map_archive_entry_dest(Path::new("items/0/../../etc/shadow"), &manifest).is_err());
        assert!(map_archive_entry_dest(Path::new("items/9/foo"), &manifest).is_err());
        assert_eq!(
            map_archive_entry_dest(Path::new("items/0/sub/a.txt"), &manifest)
                .unwrap()
                .1,
            PathBuf::from("/tmp/app/sub/a.txt")
        );
    }

    #[test]
    fn backup_skips_missing_first_path_without_index_mismatch() {
        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let guard = SafetyGuard::new(&paths, &Config::default());

        let missing = paths.config_dir.join("gone");
        let cfg_dir = paths.config_dir.join("app_a");
        let cache_dir = paths.cache_dir.join("app_b");
        std::fs::create_dir_all(&cfg_dir).unwrap();
        std::fs::create_dir_all(&cache_dir).unwrap();
        std::fs::write(cfg_dir.join("a.txt"), b"alpha").unwrap();
        std::fs::write(cache_dir.join("b.txt"), b"beta").unwrap();

        let archive = create_backup(
            "app",
            &[missing, cfg_dir.clone(), cache_dir.clone()],
            &paths,
        )
        .unwrap();
        guard.safe_remove(&cfg_dir).unwrap();
        guard.safe_remove(&cache_dir).unwrap();

        let report = restore_backup(&archive, &guard, false).unwrap();
        assert_eq!(
            report.restored_paths,
            vec![cfg_dir.clone(), cache_dir.clone()]
        );
        assert_eq!(std::fs::read(cfg_dir.join("a.txt")).unwrap(), b"alpha");
        assert_eq!(std::fs::read(cache_dir.join("b.txt")).unwrap(), b"beta");
    }

    #[test]
    fn restore_rejects_archive_symlink_traversal_even_in_dry_run() {
        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let guard = SafetyGuard::new(&paths, &Config::default());
        let protected_ssh = paths.system_etc.join("ssh");
        std::fs::create_dir_all(&protected_ssh).unwrap();

        let evil_tar = dir.path().join("sym-escape.tar.gz");
        let file = File::create(&evil_tar).unwrap();
        let enc = GzEncoder::new(file, Compression::default());
        let mut builder = Builder::new(enc);

        let manifest = BackupManifest {
            version: 1,
            target: "sym".into(),
            created_unix_secs: 0,
            entries: vec![BackupEntry {
                archive_root: "items/0".into(),
                original_path: paths.config_dir.join("app"),
                is_dir: true,
                is_symlink: false,
            }],
        };
        let manifest_bytes = serde_json::to_vec(&manifest).unwrap();
        let mut m_hdr = Header::new_gnu();
        m_hdr.set_size(manifest_bytes.len() as u64);
        m_hdr.set_mode(0o644);
        m_hdr.set_cksum();
        builder
            .append_data(&mut m_hdr, MANIFEST_NAME, manifest_bytes.as_slice())
            .unwrap();

        let mut sym_hdr = Header::new_gnu();
        sym_hdr.set_entry_type(EntryType::Symlink);
        sym_hdr.set_size(0);
        sym_hdr.set_mode(0o777);
        sym_hdr.set_link_name(&protected_ssh).unwrap();
        sym_hdr.set_cksum();
        builder
            .append_data(&mut sym_hdr, "items/0/link", std::io::empty())
            .unwrap();

        let key = b"ssh-ed25519 AAA";
        let mut f_hdr = Header::new_gnu();
        f_hdr.set_size(key.len() as u64);
        f_hdr.set_mode(0o600);
        f_hdr.set_cksum();
        builder
            .append_data(&mut f_hdr, "items/0/link/authorized_keys", key.as_slice())
            .unwrap();

        builder.into_inner().unwrap().finish().unwrap();

        assert!(restore_backup(&evil_tar, &guard, true).is_err());
        assert!(restore_backup(&evil_tar, &guard, false).is_err());
        assert!(!protected_ssh.join("authorized_keys").exists());
    }

    #[test]
    fn restore_handles_readonly_dir_and_does_not_chmod_symlink_target() {
        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let guard = SafetyGuard::new(&paths, &Config::default());

        let app_dir = paths.config_dir.join("ro_app");
        std::fs::create_dir_all(&app_dir).unwrap();
        std::fs::write(app_dir.join("data.txt"), b"hello").unwrap();
        std::fs::set_permissions(&app_dir, std::fs::Permissions::from_mode(0o500)).unwrap();

        let archive = create_backup("ro_app", std::slice::from_ref(&app_dir), &paths).unwrap();
        std::fs::set_permissions(&app_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        guard.safe_remove(&app_dir).unwrap();

        restore_backup(&archive, &guard, false).unwrap();
        assert_eq!(std::fs::read(app_dir.join("data.txt")).unwrap(), b"hello");
        std::fs::set_permissions(&app_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        guard.safe_remove(&app_dir).unwrap();

        let protected_ssh = paths.system_etc.join("ssh");
        std::fs::create_dir_all(&protected_ssh).unwrap();
        std::fs::set_permissions(&protected_ssh, std::fs::Permissions::from_mode(0o700)).unwrap();
        symlink(&protected_ssh, &app_dir).unwrap();
        assert!(restore_backup(&archive, &guard, false).is_err());
        let mode = std::fs::metadata(&protected_ssh)
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o700);
    }

    #[test]
    fn create_backup_of_cache_dir_skips_backup_dir_and_archive_self() {
        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let guard = SafetyGuard::new(&paths, &Config::default());
        std::fs::create_dir_all(paths.cache_dir.join("demo")).unwrap();
        std::fs::write(paths.cache_dir.join("demo/item.bin"), b"payload").unwrap();
        std::fs::create_dir_all(paths.backup_dir()).unwrap();
        std::fs::write(paths.backup_dir().join("older.tar.gz"), b"existing-backup").unwrap();

        let archive =
            create_backup("cache", std::slice::from_ref(&paths.cache_dir), &paths).unwrap();
        let manifest = inspect_backup(&archive).unwrap();
        assert_eq!(manifest.entries.len(), 1);
        let file = File::open(&archive).unwrap();
        let mut tar = Archive::new(GzDecoder::new(file));
        let entry_names: Vec<String> = tar
            .entries()
            .unwrap()
            .map(|e| e.unwrap().path().unwrap().to_string_lossy().into_owned())
            .collect();
        assert!(!entry_names.iter().any(|n| n.contains(".tar.gz")));

        guard.safe_remove(&paths.cache_dir.join("demo")).unwrap();
        restore_backup(&archive, &guard, false).unwrap();
        assert_eq!(
            std::fs::read(paths.cache_dir.join("demo/item.bin")).unwrap(),
            b"payload"
        );
    }

    #[test]
    fn create_backup_via_noncanonical_cache_path_still_skips_backup_dir() {
        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        std::fs::create_dir_all(paths.cache_dir.join("demo")).unwrap();
        std::fs::write(paths.cache_dir.join("demo/item.bin"), b"payload").unwrap();
        std::fs::create_dir_all(paths.backup_dir()).unwrap();
        std::fs::write(paths.backup_dir().join("older.tar.gz"), b"existing").unwrap();

        let alias_root = dir.path().join("alias_home");
        symlink(&paths.home, &alias_root).unwrap();
        let noncanonical_cache = alias_root.join(".cache");

        let archive = create_backup(
            "cache-alias",
            std::slice::from_ref(&noncanonical_cache),
            &paths,
        )
        .unwrap();
        let file = File::open(&archive).unwrap();
        let mut tar = Archive::new(GzDecoder::new(file));
        let entry_names: Vec<String> = tar
            .entries()
            .unwrap()
            .map(|e| e.unwrap().path().unwrap().to_string_lossy().into_owned())
            .collect();
        assert!(!entry_names.iter().any(|n| n.contains(".tar.gz")));
        assert!(entry_names.iter().any(|n| n.ends_with("demo/item.bin")));
    }

    #[test]
    fn targets_overlap_backup_dir_detects_cache_and_allows_unrelated_or_symlink() {
        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        std::fs::create_dir_all(paths.backup_dir()).unwrap();
        std::fs::create_dir_all(paths.cache_dir.join("mesa")).unwrap();

        assert!(targets_overlap_backup_dir(
            std::slice::from_ref(&paths.cache_dir),
            &paths
        ));
        assert!(targets_overlap_backup_dir(
            std::slice::from_ref(&paths.home),
            &paths
        ));
        assert!(targets_overlap_backup_dir(
            std::slice::from_ref(&paths.backup_dir()),
            &paths
        ));
        assert!(!targets_overlap_backup_dir(
            std::slice::from_ref(&paths.cache_dir.join("mesa")),
            &paths
        ));

        let cache_link = paths.home.join("cache_link");
        symlink(&paths.cache_dir, &cache_link).unwrap();
        assert!(!targets_overlap_backup_dir(&[cache_link], &paths));
    }
}
