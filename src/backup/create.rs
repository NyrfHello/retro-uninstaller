use flate2::Compression;
use flate2::write::GzEncoder;
use serde::{Deserialize, Serialize};
use std::fs::{File, OpenOptions};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use tar::{Builder, Header};
use walkdir::WalkDir;

use crate::error::{Result, SmflError};
use crate::paths::SystemPaths;
use crate::safety::normalize_lexical;

pub const MANIFEST_NAME: &str = ".smfl-manifest.json";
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupSummary {
    pub archive_path: PathBuf,
    pub file_name: String,
    pub target: String,
    pub created_unix_secs: u64,
    pub entry_count: usize,
    pub archive_size_bytes: u64,
    pub inspect_error: Option<String>,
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

fn try_reserve_archive(path: PathBuf) -> Result<Option<(PathBuf, File)>> {
    match OpenOptions::new().write(true).create_new(true).open(&path) {
        Ok(file) => Ok(Some((path, file))),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(None),
        Err(e) => Err(SmflError::Io(e)),
    }
}

fn reserve_archive_file(dir: &Path, target: &str, ts: u64) -> Result<(PathBuf, File)> {
    let base = sanitize_filename_part(target);
    if let Some(res) = try_reserve_archive(dir.join(format!("{base}-{ts}.tar.gz")))? {
        return Ok(res);
    }
    for n in 1..1000u32 {
        if let Some(res) = try_reserve_archive(dir.join(format!("{base}-{ts}-{n}.tar.gz")))? {
            return Ok(res);
        }
    }
    let pid = std::process::id();
    if let Some(res) = try_reserve_archive(dir.join(format!("{base}-{ts}-{pid}.tar.gz")))? {
        return Ok(res);
    }
    for n in 1..64u32 {
        if let Some(res) = try_reserve_archive(dir.join(format!("{base}-{ts}-{pid}-{n}.tar.gz")))? {
            return Ok(res);
        }
    }
    Err(SmflError::Backup(
        "failed reserving unique backup archive path".into(),
    ))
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
            Err(err) => return Err(SmflError::Backup(err.to_string())),
        };
        let path = entry.path();
        let meta = match std::fs::symlink_metadata(path) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(SmflError::Io(e)),
        };
        let ft = meta.file_type();
        if !(ft.is_dir() || ft.is_file() || ft.is_symlink()) {
            // Skip sockets / FIFOs / device nodes safely
            continue;
        }
        let rel = path
            .strip_prefix(walk_root)
            .map_err(|e| SmflError::Backup(e.to_string()))?;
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
            Err(e) => return Err(SmflError::Io(e)),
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
        return Err(SmflError::Backup(
            "no existing paths available to back up".into(),
        ));
    }

    let backup_dir = paths.backup_dir();
    std::fs::create_dir_all(&backup_dir)?;

    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let (archive_path, file) = reserve_archive_file(&backup_dir, target, ts)?;

    let write_res = write_backup_archive(file, &archive_path, &backup_dir, target, ts, &items);
    if write_res.is_err() {
        let _ = std::fs::remove_file(&archive_path);
    }
    write_res?;
    Ok(archive_path)
}

fn write_backup_archive(
    file: File,
    archive_path: &Path,
    backup_dir: &Path,
    target: &str,
    ts: u64,
    items: &[(PathBuf, BackupEntry)],
) -> Result<()> {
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
        .map_err(|e| SmflError::Backup(format!("failed to serialize manifest: {e}")))?;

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

pub(super) fn parse_manifest_from_entry<R: Read>(
    entry: tar::Entry<'_, R>,
) -> Result<BackupManifest> {
    let mut buf = Vec::new();
    entry.take(MAX_MANIFEST_BYTES + 1).read_to_end(&mut buf)?;
    if buf.len() as u64 > MAX_MANIFEST_BYTES {
        return Err(SmflError::Restore(
            "backup manifest exceeds maximum allowed size".into(),
        ));
    }
    let manifest: BackupManifest = serde_json::from_slice(&buf)
        .map_err(|e| SmflError::Restore(format!("invalid backup manifest: {e}")))?;
    if manifest.version != 1 {
        return Err(SmflError::Restore(format!(
            "unsupported backup manifest version {}",
            manifest.version
        )));
    }
    Ok(manifest)
}
