use std::collections::HashSet;
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Instant, UNIX_EPOCH};

use super::{FsNode, ScanMessage, ScanProgress};
use crate::error::{Result, SmflError};
use crate::paths::SystemPaths;

const VIRTUAL_KERNEL_ROOTS: &[&str] = &["/proc", "/sys", "/dev"];
const SKIPPED_MOUNT_ROOTS: &[&str] = &["/mnt", "/media", "/run/media"];
const PARALLEL_SPLIT_DEPTH: usize = 3;
const MAX_SCAN_WORKERS: usize = 8;

#[cfg(unix)]
struct ShardedIdSet {
    shards: Vec<Mutex<HashSet<(u64, u64)>>>,
}

#[cfg(unix)]
impl ShardedIdSet {
    fn new() -> Self {
        let shards = (0..64).map(|_| Mutex::new(HashSet::new())).collect();
        Self { shards }
    }

    fn insert(&self, dev: u64, ino: u64) -> bool {
        let idx = ((dev.wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ ino) as usize) & 63;
        self.shards[idx]
            .lock()
            .expect("shard lock poisoned")
            .insert((dev, ino))
    }
}

#[derive(Default)]
struct AtomicScanStats {
    items_scanned: AtomicU64,
    dirs_scanned: AtomicU64,
    apparent_bytes: AtomicU64,
    disk_bytes: AtomicU64,
    errors: AtomicU64,
}

impl AtomicScanStats {
    fn snapshot(&self, current_path: PathBuf) -> ScanProgress {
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

struct WalkCtx<'a> {
    scan_root: &'a Path,
    paths: &'a SystemPaths,
    cancel: &'a AtomicBool,
    #[cfg(unix)]
    seen_inodes: ShardedIdSet,
    #[cfg(unix)]
    seen_dirs: ShardedIdSet,
    stats: AtomicScanStats,
    latest_path: Mutex<PathBuf>,
}

impl WalkCtx<'_> {
    fn record_path(&self, path: &Path) {
        let count = self.stats.items_scanned.load(Ordering::Relaxed);
        if count.is_multiple_of(128)
            && let Ok(mut slot) = self.latest_path.try_lock()
        {
            slot.clear();
            slot.push(path);
        }
    }

    fn snapshot(&self) -> ScanProgress {
        let path = self
            .latest_path
            .lock()
            .map(|p| p.clone())
            .unwrap_or_else(|_| self.scan_root.to_path_buf());
        self.stats.snapshot(path)
    }
}

fn meta_disk_bytes(meta: &std::fs::Metadata) -> u64 {
    #[cfg(unix)]
    {
        meta.blocks().saturating_mul(512)
    }
    #[cfg(not(unix))]
    {
        meta.len()
    }
}

fn meta_mtime_secs(meta: &std::fs::Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn should_skip_virtual_dir(path: &Path, scan_root: &Path) -> bool {
    if VIRTUAL_KERNEL_ROOTS.iter().any(|v| path == Path::new(v)) {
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

struct BuildFrame {
    path: PathBuf,
    name: String,
    mtime_secs: u64,
    is_hidden: bool,
    is_cache: bool,
    read_error: bool,
    pending: Vec<(PathBuf, String)>,
    children: Vec<FsNode>,
}

fn make_leaf_or_push_dir(
    path: PathBuf,
    name: String,
    follow_root_symlink: bool,
    ctx: &WalkCtx<'_>,
    stack: &mut Vec<BuildFrame>,
) -> Result<Option<FsNode>> {
    if ctx.cancel.load(Ordering::Relaxed) {
        return Err(SmflError::NotFound("scan cancelled".into()));
    }

    let is_hidden = name.starts_with('.');
    let meta_res = if follow_root_symlink {
        std::fs::metadata(&path)
    } else {
        std::fs::symlink_metadata(&path)
    };

    let Ok(meta) = meta_res else {
        ctx.stats.errors.fetch_add(1, Ordering::Relaxed);
        return Ok(Some(FsNode {
            name,
            path,
            apparent_size: 0,
            disk_usage: 0,
            item_count: 1,
            mtime_secs: 0,
            is_dir: false,
            is_symlink: false,
            is_hidden,
            is_cache: false,
            read_error: true,
            children: Vec::new(),
        }));
    };

    let mtime_secs = meta_mtime_secs(&meta);
    let is_symlink = !follow_root_symlink && meta.file_type().is_symlink();
    let is_dir = !is_symlink && meta.is_dir();

    if !is_dir {
        let mut apparent = meta.len();
        let mut disk = meta_disk_bytes(&meta);
        #[cfg(unix)]
        if meta.nlink() > 1 && !ctx.seen_inodes.insert(meta.dev(), meta.ino()) {
            apparent = 0;
            disk = 0;
        }
        if is_symlink {
            apparent = 0;
            disk = 0;
        }
        ctx.stats.items_scanned.fetch_add(1, Ordering::Relaxed);
        ctx.stats
            .apparent_bytes
            .fetch_add(apparent, Ordering::Relaxed);
        ctx.stats.disk_bytes.fetch_add(disk, Ordering::Relaxed);
        ctx.record_path(&path);

        return Ok(Some(FsNode {
            name,
            path,
            apparent_size: apparent,
            disk_usage: disk,
            item_count: 1,
            mtime_secs,
            is_dir: false,
            is_symlink,
            is_hidden,
            is_cache: false,
            read_error: false,
            children: Vec::new(),
        }));
    }

    ctx.stats.dirs_scanned.fetch_add(1, Ordering::Relaxed);
    ctx.stats.items_scanned.fetch_add(1, Ordering::Relaxed);
    ctx.record_path(&path);

    let is_cache = crate::disktree::is_user_cache_dir(&path, true, ctx.paths);
    if should_skip_virtual_dir(&path, ctx.scan_root) {
        return Ok(Some(FsNode {
            name,
            path,
            apparent_size: 0,
            disk_usage: 0,
            item_count: 1,
            mtime_secs,
            is_dir: true,
            is_symlink: false,
            is_hidden,
            is_cache: false,
            read_error: false,
            children: Vec::new(),
        }));
    }

    #[cfg(unix)]
    if !follow_root_symlink && !ctx.seen_dirs.insert(meta.dev(), meta.ino()) {
        return Ok(Some(FsNode {
            name,
            path,
            apparent_size: 0,
            disk_usage: 0,
            item_count: 1,
            mtime_secs,
            is_dir: true,
            is_symlink: false,
            is_hidden,
            is_cache: false,
            read_error: false,
            children: Vec::new(),
        }));
    }

    let mut pending = Vec::new();
    let mut read_error = false;
    match std::fs::read_dir(&path) {
        Ok(entries) => {
            for entry_res in entries {
                if ctx.cancel.load(Ordering::Relaxed) {
                    return Err(SmflError::NotFound("scan cancelled".into()));
                }
                match entry_res {
                    Ok(entry) => {
                        let child_name = entry.file_name().to_string_lossy().into_owned();
                        pending.push((entry.path(), child_name));
                    }
                    Err(_) => {
                        ctx.stats.errors.fetch_add(1, Ordering::Relaxed);
                        read_error = true;
                    }
                }
            }
        }
        Err(_) => {
            ctx.stats.errors.fetch_add(1, Ordering::Relaxed);
            read_error = true;
        }
    }
    pending.reverse();

    stack.push(BuildFrame {
        path,
        name,
        mtime_secs,
        is_hidden,
        is_cache,
        read_error,
        pending,
        children: Vec::new(),
    });
    Ok(None)
}

fn finalize_fs_node(
    name: String,
    path: PathBuf,
    base_mtime: u64,
    is_hidden: bool,
    is_cache: bool,
    read_error: bool,
    mut children: Vec<FsNode>,
) -> FsNode {
    let mut apparent_sum = 0u64;
    let mut disk_sum = 0u64;
    let mut item_sum = 1u64;
    let mut max_mtime = base_mtime;
    for child in &children {
        apparent_sum = apparent_sum.saturating_add(child.apparent_size);
        disk_sum = disk_sum.saturating_add(child.disk_usage);
        item_sum = item_sum.saturating_add(child.item_count);
        max_mtime = max_mtime.max(child.mtime_secs);
    }
    children.sort_by(|a, b| {
        b.disk_usage
            .cmp(&a.disk_usage)
            .then_with(|| a.name.cmp(&b.name))
    });
    FsNode {
        name,
        path,
        apparent_size: apparent_sum,
        disk_usage: disk_sum,
        item_count: item_sum,
        mtime_secs: max_mtime,
        is_dir: true,
        is_symlink: false,
        is_hidden,
        is_cache,
        read_error,
        children,
    }
}

fn finalize_frame(frame: BuildFrame) -> FsNode {
    finalize_fs_node(
        frame.name,
        frame.path,
        frame.mtime_secs,
        frame.is_hidden,
        frame.is_cache,
        frame.read_error,
        frame.children,
    )
}

fn scan_subtree_sync(
    root: PathBuf,
    root_name: String,
    follow_root_symlink: bool,
    ctx: &WalkCtx<'_>,
) -> Result<FsNode> {
    let mut stack: Vec<BuildFrame> = Vec::new();
    let mut finished_root: Option<FsNode> = None;

    if let Some(leaf) =
        make_leaf_or_push_dir(root, root_name, follow_root_symlink, ctx, &mut stack)?
    {
        finished_root = Some(leaf);
    }

    while let Some(top) = stack.last_mut() {
        if ctx.cancel.load(Ordering::Relaxed) {
            return Err(SmflError::NotFound("scan cancelled".into()));
        }
        if let Some((child_path, child_name)) = top.pending.pop() {
            if let Some(leaf) =
                make_leaf_or_push_dir(child_path, child_name, false, ctx, &mut stack)?
                && let Some(parent) = stack.last_mut()
            {
                parent.children.push(leaf);
            }
        } else {
            let done_frame = stack.pop().expect("non-empty stack");
            let node = finalize_frame(done_frame);
            if let Some(parent) = stack.last_mut() {
                parent.children.push(node);
            } else {
                finished_root = Some(node);
            }
        }
    }

    finished_root.ok_or_else(|| SmflError::NotFound("empty scan".into()))
}

struct SubtreeJob {
    slot: usize,
    path: PathBuf,
    name: String,
}

struct PendingDir {
    name: String,
    path: PathBuf,
    base_mtime: u64,
    is_hidden: bool,
    is_cache: bool,
    read_error: bool,
    children: Vec<ResolvedTopChild>,
}

enum ResolvedTopChild {
    Node(FsNode),
    Dir(PendingDir),
    Slot(usize),
}

fn collect_parallel_root(
    path: PathBuf,
    name: String,
    depth: usize,
    follow_root_symlink: bool,
    ctx: &WalkCtx<'_>,
    jobs: &mut Vec<SubtreeJob>,
) -> Result<ResolvedTopChild> {
    if depth >= PARALLEL_SPLIT_DEPTH {
        let slot = jobs.len();
        jobs.push(SubtreeJob { slot, path, name });
        return Ok(ResolvedTopChild::Slot(slot));
    }

    let mut stack = Vec::new();
    if let Some(leaf) = make_leaf_or_push_dir(path, name, follow_root_symlink, ctx, &mut stack)? {
        return Ok(ResolvedTopChild::Node(leaf));
    }
    let frame = stack.pop().expect("pushed directory frame");
    let mut children = Vec::with_capacity(frame.pending.len());
    for (child_path, child_name) in frame.pending.into_iter().rev() {
        children.push(collect_parallel_root(
            child_path,
            child_name,
            depth + 1,
            false,
            ctx,
            jobs,
        )?);
    }

    Ok(ResolvedTopChild::Dir(PendingDir {
        name: frame.name,
        path: frame.path,
        base_mtime: frame.mtime_secs,
        is_hidden: frame.is_hidden,
        is_cache: frame.is_cache,
        read_error: frame.read_error,
        children,
    }))
}

fn assemble_pending_child(child: ResolvedTopChild, slots: &mut [Option<FsNode>]) -> FsNode {
    match child {
        ResolvedTopChild::Node(n) => n,
        ResolvedTopChild::Slot(idx) => slots[idx].take().expect("completed subtree slot"),
        ResolvedTopChild::Dir(dir) => {
            let children = dir
                .children
                .into_iter()
                .map(|c| assemble_pending_child(c, slots))
                .collect();
            finalize_fs_node(
                dir.name,
                dir.path,
                dir.base_mtime,
                dir.is_hidden,
                dir.is_cache,
                dir.read_error,
                children,
            )
        }
    }
}

pub fn scan_fs_sync(
    root: &Path,
    paths: &SystemPaths,
    cancel: &AtomicBool,
    on_progress: &mut dyn FnMut(ScanProgress),
) -> Result<FsNode> {
    if !root.exists() {
        return Err(SmflError::NotFound(format!(
            "path does not exist: {}",
            root.display()
        )));
    }
    let root_name = root
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| root.display().to_string());

    let ctx = WalkCtx {
        scan_root: root,
        paths,
        cancel,
        #[cfg(unix)]
        seen_inodes: ShardedIdSet::new(),
        #[cfg(unix)]
        seen_dirs: ShardedIdSet::new(),
        stats: AtomicScanStats::default(),
        latest_path: Mutex::new(root.to_path_buf()),
    };
    on_progress(ctx.stats.snapshot(root.to_path_buf()));

    let mut jobs = Vec::new();
    let root_tree = collect_parallel_root(root.to_path_buf(), root_name, 0, true, &ctx, &mut jobs)?;

    let results: Vec<Mutex<Option<FsNode>>> = (0..jobs.len()).map(|_| Mutex::new(None)).collect();
    if jobs.len() == 1 {
        let job = jobs.into_iter().next().expect("single job");
        let node = scan_subtree_sync(job.path, job.name, false, &ctx)?;
        *results[job.slot].lock().expect("result lock") = Some(node);
    } else if !jobs.is_empty() {
        let total_jobs = jobs.len();
        let next_idx = AtomicUsize::new(0);
        let finished_jobs = AtomicUsize::new(0);
        let workers = std::thread::available_parallelism()
            .map(usize::from)
            .unwrap_or(4)
            .clamp(2, MAX_SCAN_WORKERS)
            .min(total_jobs);
        let first_err: Mutex<Option<SmflError>> = Mutex::new(None);
        let (wake_tx, wake_rx) = mpsc::sync_channel::<()>(1);
        std::thread::scope(|scope| {
            for _ in 0..workers {
                let wake_tx = wake_tx.clone();
                let ctx_ref = &ctx;
                let jobs_ref = &jobs;
                let results_ref = &results;
                let next_ref = &next_idx;
                let finished_ref = &finished_jobs;
                let err_ref = &first_err;
                scope.spawn(move || {
                    loop {
                        if ctx_ref.cancel.load(Ordering::Relaxed) {
                            break;
                        }
                        let idx = next_ref.fetch_add(1, Ordering::Relaxed);
                        let Some(job) = jobs_ref.get(idx) else {
                            break;
                        };
                        match scan_subtree_sync(job.path.clone(), job.name.clone(), false, ctx_ref)
                        {
                            Ok(node) => {
                                *results_ref[job.slot].lock().expect("result lock") = Some(node);
                                finished_ref.fetch_add(1, Ordering::AcqRel);
                            }
                            Err(err) => {
                                let mut err_slot = err_ref.lock().expect("err lock");
                                if err_slot.is_none() {
                                    *err_slot = Some(err);
                                }
                                finished_ref.store(total_jobs, Ordering::Release);
                                let _ = wake_tx.try_send(());
                                break;
                            }
                        }
                    }
                    let _ = wake_tx.try_send(());
                });
            }
            drop(wake_tx);
            let mut last_emit = Instant::now();
            while finished_jobs.load(Ordering::Acquire) < total_jobs
                && !ctx.cancel.load(Ordering::Relaxed)
            {
                let wait_res = wake_rx.recv_timeout(std::time::Duration::from_millis(35));
                if last_emit.elapsed().as_millis() >= 35 {
                    on_progress(ctx.snapshot());
                    last_emit = Instant::now();
                }
                if matches!(wait_res, Err(mpsc::RecvTimeoutError::Disconnected)) {
                    break;
                }
            }
        });
        if let Some(err) = first_err.into_inner().expect("err lock") {
            return Err(err);
        }
        if ctx.cancel.load(Ordering::Relaxed) {
            return Err(SmflError::NotFound("scan cancelled".into()));
        }
    }

    let mut slots: Vec<Option<FsNode>> = results
        .into_iter()
        .map(|m| m.into_inner().expect("result lock"))
        .collect();
    let root_node = assemble_pending_child(root_tree, &mut slots);
    on_progress(ctx.stats.snapshot(root.to_path_buf()));
    Ok(root_node)
}

pub fn spawn_fs_scan(
    root: PathBuf,
    paths: SystemPaths,
    cancel: Arc<AtomicBool>,
) -> Receiver<ScanMessage> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut emit = |progress| {
            let _ = tx.send(ScanMessage::Progress(progress));
        };
        match scan_fs_sync(&root, &paths, &cancel, &mut emit) {
            Ok(tree) => {
                let _ = tx.send(ScanMessage::Finished(tree));
            }
            Err(_) if cancel.load(Ordering::Relaxed) => {
                let _ = tx.send(ScanMessage::Cancelled);
            }
            Err(err) => {
                let _ = tx.send(ScanMessage::Error(err.to_string()));
            }
        }
    });
    rx
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    use tempfile::TempDir;

    #[test]
    fn scan_fs_sync_collects_apparent_disk_usage_counts_and_respects_cancel() {
        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let root = dir.path().join("scan_root");
        std::fs::create_dir_all(root.join(".hidden_cache")).unwrap();
        std::fs::write(root.join("big.bin"), vec![b'a'; 4096]).unwrap();
        std::fs::write(root.join(".hidden_cache/small.bin"), vec![b'b'; 256]).unwrap();

        let outside = TempDir::new().unwrap();
        std::fs::write(outside.path().join("external.bin"), vec![b'c'; 99999]).unwrap();
        symlink(outside.path(), root.join("sym")).unwrap();

        let cancel = AtomicBool::new(false);
        let mut updates = 0usize;
        let tree = scan_fs_sync(&root, &paths, &cancel, &mut |_| updates += 1).unwrap();

        assert_eq!(tree.apparent_size, 4096 + 256);
        assert!(tree.item_count >= 4);
        assert!(
            tree.children
                .iter()
                .any(|c| c.name == ".hidden_cache" && c.is_hidden)
        );
        assert!(updates >= 1);

        let aborted = AtomicBool::new(true);
        assert!(scan_fs_sync(&root, &paths, &aborted, &mut |_| {}).is_err());
    }

    #[test]
    fn scan_fs_sync_follows_symlinked_root_and_does_not_tag_regular_file_cache() {
        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let real_dir = dir.path().join("real");
        std::fs::create_dir_all(&real_dir).unwrap();
        std::fs::write(real_dir.join("cache"), vec![1u8; 300]).unwrap();
        let link_root = dir.path().join("link_root");
        symlink(&real_dir, &link_root).unwrap();

        let cancel = AtomicBool::new(false);
        let tree = scan_fs_sync(&link_root, &paths, &cancel, &mut |_| {}).unwrap();
        assert!(tree.is_dir);
        assert_eq!(tree.apparent_size, 300);
        assert_eq!(tree.children.len(), 1);
        assert!(!tree.children[0].is_cache);
    }

    #[test]
    fn scan_fs_sync_deduplicates_hardlinks_across_parallel_subdirs_and_skips_virtual_mounts() {
        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let root = paths.home.join("parallel");
        let a = root.join("dir_a");
        let b = root.join("dir_b");
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();

        // Hardlink across separate sibling subdirectories (depth 1 -> fanned out across worker threads)
        let f_a = a.join("shared.bin");
        let f_b = b.join("shared.bin");
        std::fs::write(&f_a, vec![7u8; 4096]).unwrap();
        std::fs::hard_link(&f_a, &f_b).unwrap();

        // Symlinked directory loop must not double-count or infinitely recurse
        std::os::unix::fs::symlink(&root, b.join("loop")).unwrap();

        let cancel = AtomicBool::new(false);
        let node = scan_fs_sync(&root, &paths, &cancel, &mut |_| {}).unwrap();
        assert_eq!(node.apparent_size, 4096);

        // Virtual/mount skip behavior: skipped when scanning '/', allowed when targeted explicitly
        let slash = Path::new("/");
        assert!(should_skip_virtual_dir(Path::new("/proc"), slash));
        assert!(should_skip_virtual_dir(Path::new("/sys"), slash));
        assert!(should_skip_virtual_dir(Path::new("/dev"), slash));
        assert!(should_skip_virtual_dir(Path::new("/mnt"), slash));
        assert!(should_skip_virtual_dir(Path::new("/media"), slash));
        assert!(should_skip_virtual_dir(Path::new("/run/media"), slash));
        assert!(should_skip_virtual_dir(
            Path::new("/run/user/1000/gvfs"),
            slash
        ));
        assert!(should_skip_virtual_dir(
            Path::new("/run/user/1000/doc"),
            slash
        ));

        let mnt_target = Path::new("/mnt/usb");
        assert!(!should_skip_virtual_dir(Path::new("/mnt"), mnt_target));
        let media_target = Path::new("/run/media/alice/drive");
        assert!(!should_skip_virtual_dir(
            Path::new("/run/media"),
            media_target
        ));
    }
}
