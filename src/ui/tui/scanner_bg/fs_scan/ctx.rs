use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::UNIX_EPOCH;

use super::super::ScanProgress;
use crate::paths::SystemPaths;

const VIRTUAL_KERNEL_ROOTS: &[&str] = &["/proc", "/sys", "/dev"];
const SKIPPED_MOUNT_ROOTS: &[&str] = &["/mnt", "/media", "/run/media"];

#[cfg(unix)]
pub(super) struct ShardedIdSet {
    shards: Vec<Mutex<HashSet<(u64, u64)>>>,
}

#[cfg(unix)]
impl ShardedIdSet {
    pub(super) fn new() -> Self {
        let shards = (0..64).map(|_| Mutex::new(HashSet::new())).collect();
        Self { shards }
    }

    pub(super) fn insert(&self, dev: u64, ino: u64) -> bool {
        let idx = ((dev.wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ ino) as usize) & 63;
        self.shards[idx]
            .lock()
            .expect("shard lock poisoned")
            .insert((dev, ino))
    }
}

#[derive(Default)]
pub(super) struct AtomicScanStats {
    pub(super) items_scanned: AtomicU64,
    pub(super) dirs_scanned: AtomicU64,
    pub(super) apparent_bytes: AtomicU64,
    pub(super) disk_bytes: AtomicU64,
    pub(super) errors: AtomicU64,
}

impl AtomicScanStats {
    pub(super) fn snapshot(&self, current_path: PathBuf) -> ScanProgress {
        ScanProgress {
            current_path,
            items_scanned: self.items_scanned.load(Ordering::Relaxed),
            dirs_scanned: self.dirs_scanned.load(Ordering::Relaxed),
            apparent_bytes: self.apparent_bytes.load(Ordering::Relaxed),
            disk_bytes: self.disk_bytes.load(Ordering::Relaxed),
            errors: self.errors.load(Ordering::Relaxed),
        }
    }
}

pub(super) struct WalkCtx<'a> {
    pub(super) scan_root: &'a Path,
    pub(super) paths: &'a SystemPaths,
    pub(super) cancel: &'a AtomicBool,
    pub(super) error_abort: &'a AtomicBool,
    #[cfg(unix)]
    pub(super) seen_inodes: ShardedIdSet,
    #[cfg(unix)]
    pub(super) seen_dirs: ShardedIdSet,
    pub(super) stats: AtomicScanStats,
    pub(super) latest_path: Mutex<PathBuf>,
}

impl WalkCtx<'_> {
    pub(super) fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed) || self.error_abort.load(Ordering::Relaxed)
    }

    pub(super) fn record_path(&self, path: &Path) {
        let count = self.stats.items_scanned.load(Ordering::Relaxed);
        if count.is_multiple_of(128)
            && let Ok(mut slot) = self.latest_path.try_lock()
        {
            slot.clear();
            slot.push(path);
        }
    }

    pub(super) fn snapshot(&self) -> ScanProgress {
        let path = self
            .latest_path
            .lock()
            .map(|p| p.clone())
            .unwrap_or_else(|_| self.scan_root.to_path_buf());
        self.stats.snapshot(path)
    }
}

pub(super) fn meta_disk_bytes(meta: &std::fs::Metadata) -> u64 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        meta.blocks().saturating_mul(512)
    }
    #[cfg(not(unix))]
    {
        meta.len()
    }
}

pub(super) fn meta_mtime_secs(meta: &std::fs::Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub(super) fn should_skip_virtual_dir(path: &Path, scan_root: &Path) -> bool {
    if VIRTUAL_KERNEL_ROOTS
        .iter()
        .any(|v| path == Path::new(v) && !scan_root.starts_with(v))
    {
        return true;
    }
    if SKIPPED_MOUNT_ROOTS
        .iter()
        .any(|m| path == Path::new(m) && !scan_root.starts_with(m))
    {
        return true;
    }
    // Skip portal / gvfs FUSE mounts under /run/user/<uid>/{gvfs,doc}
    if path.starts_with("/run/user")
        && let Some(name) = path.file_name().and_then(|n| n.to_str())
    {
        return matches!(name, "gvfs" | "doc");
    }
    false
}
