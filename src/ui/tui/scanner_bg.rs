use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Instant, UNIX_EPOCH};

use crate::config::Config;
use crate::disktree::size::path_size;
use crate::error::{Result, RetroError};
use crate::paths::SystemPaths;
use crate::pkgmanager::flatpak::FlatpakAppEntry;
use crate::pkgmanager::standalone::{StandaloneIndex, normalized_standalone_base};
use crate::pkgmanager::{
    BatchPkgInfo, CommandRunner, InstalledPackage, PackageManager, RealCommandRunner, apt,
    detect_available, expand_installed_aliases, flatpak, is_generic_launcher_exec, maybe_sudo,
    pacman, reverse_dns_app_token, rpm_list_batch, snap,
};
use crate::safety::SafetyGuard;
use crate::scanner::{
    Artifact, ArtifactCategory, ResidualIndex, ScanCollector, ScanQuery, SystemHealthScan, desktop,
    sandbox, scan_package_residuals_with_index, scan_system_health, xdg,
};

const VIRTUAL_KERNEL_ROOTS: &[&str] = &["/proc", "/sys", "/dev"];
const SKIPPED_MOUNT_ROOTS: &[&str] = &["/mnt", "/media", "/run/media"];
const PARALLEL_SPLIT_DEPTH: usize = 3;
const MAX_SCAN_WORKERS: usize = 8;

#[derive(Debug, Clone)]
pub struct FsNode {
    pub name: String,
    pub path: PathBuf,
    pub apparent_size: u64,
    pub disk_usage: u64,
    pub item_count: u64,
    pub mtime_secs: u64,
    pub is_dir: bool,
    pub is_symlink: bool,
    pub is_hidden: bool,
    pub is_cache: bool,
    pub read_error: bool,
    pub children: Vec<FsNode>,
}

#[derive(Debug, Clone, Default)]
pub struct ScanProgress {
    pub current_path: PathBuf,
    pub items_scanned: u64,
    pub dirs_scanned: u64,
    pub apparent_bytes: u64,
    pub disk_bytes: u64,
    pub errors: u64,
}

#[derive(Debug)]
pub enum ScanMessage {
    Progress(ScanProgress),
    Finished(FsNode),
    Cancelled,
    Error(String),
}

#[derive(Debug, Clone)]
pub struct AppFootprint {
    pub name: String,
    pub manager: String,
    pub is_orphan: bool,
    pub packages: Vec<InstalledPackage>,
    pub artifacts: Vec<Artifact>,
    pub pkg_bytes: u64,
    pub residual_bytes: u64,
    pub total_bytes: u64,
}

#[derive(Debug, Clone, Default)]
pub struct AppsScanProgress {
    pub current_label: String,
    pub scanned: usize,
    pub total: usize,
}

#[derive(Debug)]
pub enum AppsScanMessage {
    Progress(AppsScanProgress),
    Finished(Vec<AppFootprint>),
    Cancelled,
}

#[derive(Debug)]
pub enum HealthScanMessage {
    Finished(SystemHealthScan),
    Cancelled,
    Error(String),
}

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
        return Err(RetroError::NotFound("scan cancelled".into()));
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
                    return Err(RetroError::NotFound("scan cancelled".into()));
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
            return Err(RetroError::NotFound("scan cancelled".into()));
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

    finished_root.ok_or_else(|| RetroError::NotFound("empty scan".into()))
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
        return Err(RetroError::NotFound(format!(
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
        let first_err: Mutex<Option<RetroError>> = Mutex::new(None);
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
            return Err(RetroError::NotFound("scan cancelled".into()));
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

fn batch_info_to_installed(
    info: &BatchPkgInfo,
    extra_aliases: Option<&Vec<String>>,
    runner: &dyn CommandRunner,
) -> InstalledPackage {
    let mut extra_identifiers = info.extra_identifiers.clone();
    if let Some(bridged) = extra_aliases {
        for alias in bridged {
            if !extra_identifiers.contains(alias) {
                extra_identifiers.push(alias.clone());
            }
        }
    }
    let uninstall_cmd = match info.manager {
        "pacman" => maybe_sudo(&["pacman", "-Rns", "--noconfirm", &info.name], runner),
        "apt" => maybe_sudo(&["apt-get", "remove", "-y", &info.name], runner),
        "dnf" => maybe_sudo(&["dnf", "remove", "-y", &info.name], runner),
        "zypper" => maybe_sudo(&["zypper", "remove", "-y", &info.name], runner),
        _ => Vec::new(),
    };
    InstalledPackage {
        manager: info.manager,
        canonical_id: info.name.clone(),
        display_name: info.name.clone(),
        extra_identifiers,
        uninstall_cmd,
        standalone_paths: Vec::new(),
        installed_size_bytes: info.installed_size_bytes,
    }
}

#[allow(clippy::too_many_arguments)]
fn resolve_packages_cached(
    query_names: &[String],
    managers: &[Box<dyn PackageManager>],
    batch_by_key: &HashMap<(&'static str, String), BatchPkgInfo>,
    batch_loaded_mgrs: &BTreeSet<&'static str>,
    bridged_terms: &HashMap<(&'static str, String), Vec<String>>,
    flatpak_apps: Option<&[FlatpakAppEntry]>,
    snap_list: Option<&[String]>,
    standalone_index: &StandaloneIndex,
    runner: &dyn CommandRunner,
    paths: &SystemPaths,
) -> Vec<InstalledPackage> {
    let mut pkgs: Vec<InstalledPackage> = Vec::new();
    for q in query_names {
        if q.starts_with('-') {
            continue;
        }
        let q_lower = q.to_ascii_lowercase();
        for mgr in managers {
            let mgr_name = mgr.name();
            let found = match mgr_name {
                "flatpak" => flatpak_apps.and_then(|apps| flatpak::match_in_list(q, apps)),
                "snap" => snap_list.and_then(|snaps| snap::match_in_list(q, snaps, runner, paths)),
                "standalone" => standalone_index.find_package(q),
                _ if batch_loaded_mgrs.contains(mgr_name) => {
                    batch_by_key.get(&(mgr_name, q_lower.clone())).map(|info| {
                        batch_info_to_installed(
                            info,
                            bridged_terms.get(&(mgr_name, info.name.to_ascii_lowercase())),
                            runner,
                        )
                    })
                }
                _ => mgr.find_package(q, runner, paths),
            };
            if let Some(pkg) = found
                && !pkgs
                    .iter()
                    .any(|p| p.manager == pkg.manager && p.canonical_id == pkg.canonical_id)
            {
                pkgs.push(pkg);
            }
        }
    }
    pkgs
}

fn push_alias_target(
    alias_to_pkgs: &mut BTreeMap<String, Vec<(&'static str, String)>>,
    alias: String,
    mgr_name: &'static str,
    canonical: &str,
) {
    let list = alias_to_pkgs.entry(alias).or_default();
    if !list.iter().any(|(m, id)| *m == mgr_name && id == canonical) {
        list.push((mgr_name, canonical.to_string()));
    }
}

fn merge_footprint_entry(
    existing: &mut AppFootprint,
    pkgs: Vec<InstalledPackage>,
    artifacts: Vec<Artifact>,
) {
    for art in artifacts {
        if !existing.artifacts.iter().any(|a| a.path == art.path) {
            existing.residual_bytes = existing.residual_bytes.saturating_add(art.size_bytes);
            existing.artifacts.push(art);
        }
    }
    for p in pkgs {
        if !existing
            .packages
            .iter()
            .any(|ep| ep.manager == p.manager && ep.canonical_id == p.canonical_id)
        {
            existing.pkg_bytes = existing.pkg_bytes.saturating_add(p.installed_size_bytes);
            existing.packages.push(p);
        }
    }
    existing.total_bytes = existing.pkg_bytes.saturating_add(existing.residual_bytes);
    if !existing.packages.is_empty() {
        let mut mgrs: Vec<&str> = existing.packages.iter().map(|p| p.manager).collect();
        mgrs.sort_unstable();
        mgrs.dedup();
        existing.manager = mgrs.join(",");
    }
}

pub fn scan_apps_sync(
    paths: &SystemPaths,
    config: &Config,
    guard: &SafetyGuard,
    runner: &dyn CommandRunner,
    deep: bool,
    cancel: &AtomicBool,
    on_progress: &mut dyn FnMut(AppsScanProgress),
) -> Vec<AppFootprint> {
    let mut footprints: BTreeMap<String, AppFootprint> = BTreeMap::new();
    let mut query_groups: BTreeMap<String, Vec<String>> = BTreeMap::new();

    on_progress(AppsScanProgress {
        current_label: "Discovering installed apps & packages...".into(),
        scanned: 0,
        total: 1,
    });

    let managers = detect_available(runner);
    let has_flatpak = managers.iter().any(|m| m.name() == "flatpak");
    let flatpak_apps = if has_flatpak {
        flatpak::try_list_installed_apps(runner)
    } else {
        None
    };
    let flatpak_ok = !has_flatpak || flatpak_apps.is_some();

    let has_snap = managers.iter().any(|m| m.name() == "snap");
    let snap_list = if has_snap {
        snap::try_list_installed_snaps(runner)
    } else {
        None
    };
    let snap_ok = !has_snap || snap_list.is_some();

    let mut standalone_index = StandaloneIndex::build(paths);
    let mut owned_opt_roots: BTreeSet<PathBuf> = BTreeSet::new();

    let mut known_installed: BTreeSet<String> = BTreeSet::new();
    let mut alias_to_pkgs: BTreeMap<String, Vec<(&'static str, String)>> = BTreeMap::new();
    let mut batch_by_key: HashMap<(&'static str, String), BatchPkgInfo> = HashMap::new();
    let mut batch_loaded_mgrs: BTreeSet<&'static str> = BTreeSet::new();
    let mut desktop_app_candidates: BTreeSet<(&'static str, String)> = BTreeSet::new();
    let mut failed_managers: BTreeSet<&'static str> = BTreeSet::new();
    if has_flatpak && flatpak_apps.is_none() {
        failed_managers.insert("flatpak");
    }
    if has_snap && snap_list.is_none() {
        failed_managers.insert("snap");
    }

    let mut mgr_order: Vec<&Box<dyn PackageManager>> = managers
        .iter()
        .filter(|m| m.name() != "standalone")
        .collect();
    for mgr in &managers {
        if mgr.name() == "standalone" {
            mgr_order.push(mgr);
        }
    }

    for mgr in mgr_order {
        if cancel.load(Ordering::Relaxed) {
            return Vec::new();
        }
        let mgr_name = mgr.name();
        if mgr_name == "flatpak" {
            if let Some(ref apps) = flatpak_apps {
                for entry in apps {
                    let id_lower = entry.app_id.to_ascii_lowercase();
                    if id_lower.starts_with('-') {
                        continue;
                    }
                    let mut aliases = BTreeSet::new();
                    expand_installed_aliases(&id_lower, &mut aliases);
                    let name_lower = entry.app_name.trim().to_ascii_lowercase();
                    if !name_lower.is_empty() {
                        aliases.insert(name_lower);
                    }
                    for alias in &aliases {
                        known_installed.insert(alias.clone());
                        push_alias_target(
                            &mut alias_to_pkgs,
                            alias.clone(),
                            "flatpak",
                            &entry.app_id,
                        );
                    }
                    desktop_app_candidates.insert(("flatpak", entry.app_id.clone()));
                    query_groups
                        .entry(id_lower)
                        .or_default()
                        .push(entry.app_id.clone());
                }
            }
            continue;
        }

        if mgr_name == "snap" {
            if let Some(ref snaps) = snap_list {
                for raw in snaps {
                    let trimmed = raw.trim();
                    if trimmed.is_empty() || trimmed.starts_with('-') {
                        continue;
                    }
                    let lower = trimmed.to_ascii_lowercase();
                    let mut aliases = BTreeSet::new();
                    expand_installed_aliases(&lower, &mut aliases);
                    for alias in &aliases {
                        known_installed.insert(alias.clone());
                        push_alias_target(&mut alias_to_pkgs, alias.clone(), "snap", trimmed);
                    }
                    desktop_app_candidates.insert(("snap", trimmed.to_string()));
                    let entry = query_groups.entry(lower).or_default();
                    if !entry.iter().any(|s| s == trimmed) {
                        entry.push(trimmed.to_string());
                    }
                }
            }
            continue;
        }

        if mgr_name == "standalone" {
            standalone_index.remove_paths_matching(&owned_opt_roots);
            for raw in standalone_index.installed_stems() {
                let trimmed = raw.trim();
                if trimmed.is_empty() || trimmed.starts_with('-') {
                    continue;
                }
                let lower = trimmed.to_ascii_lowercase();
                let canonical_target = normalized_standalone_base(trimmed);
                if canonical_target.is_empty() || canonical_target.starts_with('-') {
                    continue;
                }
                let mut aliases = BTreeSet::new();
                expand_installed_aliases(&lower, &mut aliases);
                expand_installed_aliases(&canonical_target, &mut aliases);
                aliases.insert(canonical_target.clone());
                for alias in &aliases {
                    known_installed.insert(alias.clone());
                    push_alias_target(
                        &mut alias_to_pkgs,
                        alias.clone(),
                        "standalone",
                        &canonical_target,
                    );
                }
                let entry = query_groups.entry(canonical_target.clone()).or_default();
                if !entry.contains(&canonical_target) {
                    entry.push(canonical_target);
                }
            }
            continue;
        }

        // Native distro managers: prefer single-command batch metadata, fall back to list_installed_names
        let batch_opt = match mgr_name {
            "pacman" => pacman::list_batch_packages(runner),
            "apt" => apt::list_batch_packages(runner, paths),
            "dnf" | "zypper" => rpm_list_batch(mgr_name, runner),
            _ => None,
        };
        if let Some(batch) = batch_opt {
            batch_loaded_mgrs.insert(mgr_name);
            for info in batch {
                let trimmed = info.name.trim();
                if trimmed.is_empty() || trimmed.starts_with('-') {
                    continue;
                }
                let lower = trimmed.to_ascii_lowercase();
                let mut aliases = BTreeSet::new();
                expand_installed_aliases(&lower, &mut aliases);
                for stem in &info.desktop_stems {
                    let s_lower = stem.to_ascii_lowercase();
                    if !s_lower.is_empty() && !xdg::is_desktop_infra_dir(&s_lower) {
                        expand_installed_aliases(&s_lower, &mut aliases);
                    }
                }
                for extra in &info.extra_identifiers {
                    let e_lower = extra.to_ascii_lowercase();
                    if !e_lower.is_empty()
                        && !xdg::is_desktop_infra_dir(&e_lower)
                        && !is_generic_launcher_exec(&e_lower)
                    {
                        known_installed.insert(e_lower.clone());
                        expand_installed_aliases(&e_lower, &mut known_installed);
                    }
                }
                for opt_rel in &info.opt_paths {
                    owned_opt_roots.insert(paths.system_opt.join(opt_rel));
                }
                for alias in &aliases {
                    known_installed.insert(alias.clone());
                    push_alias_target(&mut alias_to_pkgs, alias.clone(), mgr_name, trimmed);
                }
                if info.explicit
                    && !info.desktop_stems.is_empty()
                    && !xdg::is_desktop_infra_dir(&lower)
                {
                    desktop_app_candidates.insert((mgr_name, info.name.clone()));
                }
                batch_by_key.insert((mgr_name, lower), info);
            }
            continue;
        }

        match mgr.list_installed_names_checked(runner, paths) {
            Some(names) => {
                for raw in names {
                    let trimmed = raw.trim();
                    if trimmed.is_empty() || trimmed.starts_with('-') {
                        continue;
                    }
                    let lower = trimmed.to_ascii_lowercase();
                    let mut aliases = BTreeSet::new();
                    expand_installed_aliases(&lower, &mut aliases);
                    for alias in &aliases {
                        known_installed.insert(alias.clone());
                        push_alias_target(&mut alias_to_pkgs, alias.clone(), mgr_name, trimmed);
                    }
                }
            }
            None => {
                failed_managers.insert(mgr_name);
            }
        }
    }

    // Bridge system .desktop metadata (Name / StartupWMClass / Exec) to installed packages
    // and seed untouched GUI apps into `query_groups` so heavy desktop apps appear even at 0 residuals.
    let mut bridged_terms: HashMap<(&'static str, String), Vec<String>> = HashMap::new();
    for sys_app in desktop::list_system_desktop_apps(paths) {
        if cancel.load(Ordering::Relaxed) {
            return Vec::new();
        }
        let active_desktop = sys_app.exec_present
            || sys_app
                .flatpak_app_id_lower
                .as_deref()
                .is_some_and(|fp| known_installed.contains(fp));
        let exec_cand = sys_app
            .exec_bin_lower
            .as_deref()
            .filter(|b| !is_generic_launcher_exec(b));
        let name_cand = sys_app
            .name_lower
            .as_deref()
            .filter(|n| !is_generic_launcher_exec(n));
        if active_desktop {
            expand_installed_aliases(&sys_app.stem_lower, &mut known_installed);
            if let Some(ref wm) = sys_app.wm_class_lower {
                expand_installed_aliases(wm, &mut known_installed);
            }
            if let Some(ec) = exec_cand {
                expand_installed_aliases(ec, &mut known_installed);
            }
            for wb in &sys_app.wrapper_bins_lower {
                if !is_generic_launcher_exec(wb) {
                    expand_installed_aliases(wb, &mut known_installed);
                }
            }
            if let Some(nc) = name_cand {
                expand_installed_aliases(nc, &mut known_installed);
            }
        }
        let mut matched_pkgs: Vec<(&'static str, String)> = Vec::new();
        for cand in [Some(sys_app.stem_lower.as_str()), exec_cand, name_cand]
            .into_iter()
            .flatten()
            .chain(
                sys_app
                    .wrapper_bins_lower
                    .iter()
                    .map(String::as_str)
                    .filter(|b| !is_generic_launcher_exec(b)),
            )
        {
            if let Some(hits) = alias_to_pkgs.get(cand) {
                for hit in hits {
                    if !matched_pkgs.contains(hit) {
                        matched_pkgs.push(hit.clone());
                    }
                }
            }
        }
        for (mgr_name, pkg_id) in matched_pkgs {
            let pkg_lower = pkg_id.to_ascii_lowercase();
            if xdg::is_desktop_infra_dir(&pkg_lower) || is_generic_launcher_exec(&pkg_lower) {
                continue;
            }
            let is_explicit = batch_by_key
                .get(&(mgr_name, pkg_lower.clone()))
                .is_none_or(|b| b.explicit);
            if is_explicit && !sys_app.hidden {
                desktop_app_candidates.insert((mgr_name, pkg_id.clone()));
            }
            for bridge in [
                Some(sys_app.stem_lower.as_str()),
                sys_app.wm_class_lower.as_deref(),
                name_cand,
                exec_cand,
            ]
            .into_iter()
            .flatten()
            .chain(
                sys_app
                    .wrapper_bins_lower
                    .iter()
                    .map(String::as_str)
                    .filter(|b| !is_generic_launcher_exec(b)),
            ) {
                if bridge.len() >= 2
                    && !xdg::is_desktop_infra_dir(bridge)
                    && !is_generic_launcher_exec(bridge)
                {
                    known_installed.insert(bridge.to_string());
                    push_alias_target(&mut alias_to_pkgs, bridge.to_string(), mgr_name, &pkg_id);
                    let list = bridged_terms
                        .entry((mgr_name, pkg_lower.clone()))
                        .or_default();
                    if !list.iter().any(|x| x == bridge) {
                        list.push(bridge.to_string());
                    }
                }
            }
        }
    }

    for (mgr_name, pkg_id) in &desktop_app_candidates {
        if matches!(*mgr_name, "flatpak" | "snap" | "standalone") {
            continue;
        }
        let lower = pkg_id.to_ascii_lowercase();
        let group = query_groups.entry(lower).or_default();
        if !group.contains(pkg_id) {
            group.push(pkg_id.clone());
        }
    }

    // Match on-disk XDG, sandbox, and configured custom_scan_dirs against installed package identifiers
    let mut scan_roots = vec![
        paths.config_dir.clone(),
        paths.data_dir.clone(),
        paths.cache_dir.clone(),
        paths.home.join(".var/app"),
        paths.home.join("snap"),
    ];
    for raw_dir in &config.paths.custom_scan_dirs {
        let expanded = paths.expand_tilde(raw_dir);
        if !scan_roots.contains(&expanded) {
            scan_roots.push(expanded);
        }
    }

    let mut matched_dir_terms: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for dir in &scan_roots {
        if cancel.load(Ordering::Relaxed) {
            return Vec::new();
        }
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.flatten() {
                if !entry.file_type().is_ok_and(|t| t.is_dir()) {
                    continue;
                }
                let name = entry.file_name().to_string_lossy().into_owned();
                let lower = name.to_ascii_lowercase();
                if lower.starts_with('-') || xdg::is_desktop_infra_dir(&lower) {
                    continue;
                }
                let snap_base = if dir.ends_with("snap") {
                    lower.rsplit_once('_').and_then(|(base, inst)| {
                        (!base.is_empty() && !inst.is_empty()).then_some(base)
                    })
                } else {
                    None
                };
                let lookup_key = reverse_dns_app_token(&lower)
                    .filter(|tok| {
                        !alias_to_pkgs.contains_key(&lower) && alias_to_pkgs.contains_key(*tok)
                    })
                    .or_else(|| {
                        snap_base.filter(|base| {
                            !alias_to_pkgs.contains_key(&lower) && alias_to_pkgs.contains_key(*base)
                        })
                    })
                    .or_else(|| {
                        xdg::strip_companion_dir_suffix(&lower).filter(|stem| {
                            !alias_to_pkgs.contains_key(&lower) && alias_to_pkgs.contains_key(*stem)
                        })
                    })
                    .unwrap_or(lower.as_str());
                if let Some(pkg_targets) = alias_to_pkgs.get(lookup_key) {
                    let group_key = if pkg_targets.iter().all(|(m, _)| *m == "flatpak")
                        && let Some((_, fp_id)) = pkg_targets.first()
                    {
                        fp_id.to_ascii_lowercase()
                    } else {
                        lookup_key.to_string()
                    };
                    let group = query_groups.entry(group_key.clone()).or_default();
                    for (_, target_id) in pkg_targets {
                        if !group.contains(target_id) {
                            group.push(target_id.clone());
                        }
                    }
                    let extra_terms = matched_dir_terms.entry(group_key).or_default();
                    if !extra_terms.contains(&lower) {
                        extra_terms.push(lower);
                    }
                }
            }
        }
    }

    if cancel.load(Ordering::Relaxed) {
        return Vec::new();
    }

    // Single-pass orphan detection reusing `known_installed` (avoids re-running package managers)
    let path_bins = xdg::collect_path_executables(paths);
    let mut orphan_collector = ScanCollector::new(guard);
    if failed_managers.is_empty() {
        xdg::scan_orphans(paths, &known_installed, &path_bins, &mut orphan_collector);
    }
    sandbox::scan_orphans_with_status(
        paths,
        &known_installed,
        flatpak_ok,
        snap_ok,
        &mut orphan_collector,
    );
    for art in orphan_collector.finish().artifacts {
        let app_name = art
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| art.path.display().to_string());
        let key = format!("orphan:{}", app_name.to_ascii_lowercase());
        let entry = footprints.entry(key).or_insert_with(|| AppFootprint {
            name: app_name,
            manager: "orphan".into(),
            is_orphan: true,
            packages: Vec::new(),
            artifacts: Vec::new(),
            pkg_bytes: 0,
            residual_bytes: 0,
            total_bytes: 0,
        });
        if !entry.artifacts.iter().any(|a| a.path == art.path) {
            entry.residual_bytes = entry.residual_bytes.saturating_add(art.size_bytes);
            entry.total_bytes = entry.residual_bytes;
            entry.artifacts.push(art);
        }
    }

    let residual_index = ResidualIndex::build(paths, config, deep, cancel);
    if cancel.load(Ordering::Relaxed) {
        return Vec::new();
    }

    let groups: Vec<(String, Vec<String>)> = query_groups.into_iter().collect();
    let total = groups.len().max(1);
    for (idx, (group_key, query_names)) in groups.into_iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return Vec::new();
        }
        let label = query_names
            .first()
            .cloned()
            .unwrap_or_else(|| group_key.clone());
        if idx % 5 == 0 || idx + 1 == total {
            on_progress(AppsScanProgress {
                current_label: label.clone(),
                scanned: idx + 1,
                total,
            });
        }
        if query_names.is_empty() {
            continue;
        }
        let pkgs = resolve_packages_cached(
            &query_names,
            &managers,
            &batch_by_key,
            &batch_loaded_mgrs,
            &bridged_terms,
            flatpak_apps.as_deref(),
            snap_list.as_deref(),
            &standalone_index,
            runner,
            paths,
        );

        let primary_pkg = pkgs.first().cloned();
        let manager_label = if pkgs.is_empty() {
            "native".to_string()
        } else {
            let mut mgrs: Vec<&str> = pkgs.iter().map(|p| p.manager).collect();
            mgrs.sort_unstable();
            mgrs.dedup();
            mgrs.join(",")
        };
        let mut query = ScanQuery::from_packages(&label, &pkgs);
        if let Some(extra_terms) = matched_dir_terms.get(&group_key) {
            for t in extra_terms {
                if !query.terms.contains(t) {
                    query.terms.push(t.clone());
                }
            }
        }
        let Ok(scan) =
            scan_package_residuals_with_index(&query, &residual_index, paths, config, guard, deep)
        else {
            continue;
        };

        let mut artifacts = scan.artifacts;
        for pkg in &pkgs {
            for sp in &pkg.standalone_paths {
                if !artifacts.iter().any(|a| &a.path == sp) && guard.check_deletable(sp).is_ok() {
                    artifacts.push(Artifact {
                        category: ArtifactCategory::Binary,
                        path: sp.clone(),
                        size_bytes: path_size(sp),
                        reason: "Standalone application binary / directory".into(),
                    });
                }
            }
        }

        let is_desktop_candidate = pkgs
            .iter()
            .any(|p| desktop_app_candidates.contains(&(p.manager, p.canonical_id.clone())));

        if artifacts.is_empty() && primary_pkg.is_none() {
            continue;
        }
        if artifacts.is_empty()
            && !is_desktop_candidate
            && primary_pkg
                .as_ref()
                .is_some_and(|p| p.manager != "flatpak" && p.manager != "snap")
        {
            continue;
        }

        let canonical_key = primary_pkg
            .as_ref()
            .map(|p| format!("app:{}", p.canonical_id.to_ascii_lowercase()))
            .unwrap_or_else(|| format!("app:{}", label.to_ascii_lowercase()));

        // Merge into an existing footprint if canonical_key matches OR any installed package overlaps
        let matching_existing_key = if footprints.contains_key(&canonical_key) {
            Some(canonical_key.clone())
        } else {
            footprints
                .iter()
                .find(|(_, fp)| {
                    !fp.is_orphan
                        && fp.packages.iter().any(|ep| {
                            pkgs.iter().any(|p| {
                                p.manager == ep.manager && p.canonical_id == ep.canonical_id
                            })
                        })
                })
                .map(|(k, _)| k.clone())
        };

        if let Some(existing_key) = matching_existing_key
            && let Some(existing) = footprints.get_mut(&existing_key)
        {
            merge_footprint_entry(existing, pkgs, artifacts);
        } else {
            let display = primary_pkg
                .as_ref()
                .map(|p| p.canonical_id.clone())
                .unwrap_or(label);
            let pkg_bytes = pkgs
                .iter()
                .fold(0u64, |acc, p| acc.saturating_add(p.installed_size_bytes));
            let residual_bytes = artifacts
                .iter()
                .fold(0u64, |acc, a| acc.saturating_add(a.size_bytes));
            let total_bytes = pkg_bytes.saturating_add(residual_bytes);
            footprints.insert(
                canonical_key,
                AppFootprint {
                    name: display,
                    manager: manager_label,
                    is_orphan: false,
                    packages: pkgs,
                    artifacts,
                    pkg_bytes,
                    residual_bytes,
                    total_bytes,
                },
            );
        }
    }

    let mut out: Vec<AppFootprint> = footprints.into_values().collect();
    out.sort_by(|a, b| {
        b.total_bytes
            .cmp(&a.total_bytes)
            .then_with(|| a.name.cmp(&b.name))
    });
    out
}

pub fn spawn_apps_scan(
    paths: SystemPaths,
    config: Config,
    guard: SafetyGuard,
    deep: bool,
    cancel: Arc<AtomicBool>,
) -> Receiver<AppsScanMessage> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let runner = RealCommandRunner::from_paths(&paths);
        let mut emit = |progress| {
            let _ = tx.send(AppsScanMessage::Progress(progress));
        };
        let apps = scan_apps_sync(&paths, &config, &guard, &runner, deep, &cancel, &mut emit);
        if cancel.load(Ordering::Relaxed) {
            let _ = tx.send(AppsScanMessage::Cancelled);
        } else {
            let _ = tx.send(AppsScanMessage::Finished(apps));
        }
    });
    rx
}

pub fn spawn_health_scan(
    paths: SystemPaths,
    config: Config,
    guard: SafetyGuard,
    cancel: Arc<AtomicBool>,
) -> Receiver<HealthScanMessage> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        if cancel.load(Ordering::Relaxed) {
            let _ = tx.send(HealthScanMessage::Cancelled);
            return;
        }
        let runner = RealCommandRunner::from_paths(&paths);
        match scan_system_health(&paths, &config, &guard, &runner, false) {
            Ok(report) => {
                if cancel.load(Ordering::Relaxed) {
                    let _ = tx.send(HealthScanMessage::Cancelled);
                } else {
                    let _ = tx.send(HealthScanMessage::Finished(report));
                }
            }
            Err(err) => {
                let _ = tx.send(HealthScanMessage::Error(err.to_string()));
            }
        }
    });
    rx
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pkgmanager::{CommandOutput, CommandRunner};
    use std::os::unix::fs::symlink;
    use tempfile::TempDir;

    struct FakeAppsRunner;
    impl CommandRunner for FakeAppsRunner {
        fn is_available(&self, program: &str) -> bool {
            program == "flatpak"
        }
        fn run(&self, program: &str, args: &[&str]) -> Result<CommandOutput> {
            if program == "flatpak" && args.contains(&"list") {
                return Ok(CommandOutput {
                    status_code: 0,
                    stdout: "com.discordapp.Discord\tDiscord\n".into(),
                    stderr: String::new(),
                });
            }
            Ok(CommandOutput {
                status_code: 1,
                stdout: String::new(),
                stderr: String::new(),
            })
        }
    }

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
    fn scan_apps_sync_groups_installed_apps_and_orphans_biggest_first() {
        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let cfg = Config::default();
        let guard = SafetyGuard::new(&paths, &cfg);

        std::fs::create_dir_all(paths.home.join(".var/app/com.discordapp.Discord")).unwrap();
        std::fs::write(
            paths.home.join(".var/app/com.discordapp.Discord/cache.dat"),
            vec![1u8; 2000],
        )
        .unwrap();
        std::fs::create_dir_all(paths.config_dir.join("ghost-app")).unwrap();
        std::fs::write(paths.config_dir.join("ghost-app/conf"), vec![2u8; 5000]).unwrap();

        let cancel = AtomicBool::new(false);
        let apps = scan_apps_sync(
            &paths,
            &cfg,
            &guard,
            &FakeAppsRunner,
            false,
            &cancel,
            &mut |_| {},
        );

        assert_eq!(apps.len(), 2);
        assert_eq!(apps[0].name, "ghost-app");
        assert!(apps[0].is_orphan);
        assert_eq!(apps[0].total_bytes, 5000);
        assert_eq!(apps[1].name, "com.discordapp.Discord");
        assert!(!apps[1].is_orphan);
        assert_eq!(apps[1].total_bytes, 2000);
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
    fn scan_apps_sync_deduplicates_standalone_appimage_and_includes_binary_artifact() {
        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let cfg = Config::default();
        let guard = SafetyGuard::new(&paths, &cfg);
        std::fs::create_dir_all(paths.home.join("Applications")).unwrap();
        std::fs::write(
            paths.home.join("Applications/Obsidian-1.7.0.AppImage"),
            vec![7u8; 4096],
        )
        .unwrap();

        struct NoPkgRunner;
        impl CommandRunner for NoPkgRunner {
            fn is_available(&self, _p: &str) -> bool {
                false
            }
            fn run(&self, _p: &str, _a: &[&str]) -> Result<CommandOutput> {
                Ok(CommandOutput {
                    status_code: 1,
                    stdout: String::new(),
                    stderr: String::new(),
                })
            }
        }

        let cancel = AtomicBool::new(false);
        let apps = scan_apps_sync(
            &paths,
            &cfg,
            &guard,
            &NoPkgRunner,
            false,
            &cancel,
            &mut |_| {},
        );
        assert_eq!(apps.len(), 1);
        assert_eq!(apps[0].total_bytes, 4096);
        assert!(!apps[0].artifacts.is_empty());
    }

    #[test]
    fn scan_apps_sync_resolves_mixed_case_dirs_skips_infra_and_dedups_flatpak_native() {
        use std::sync::atomic::AtomicUsize;

        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let cfg = Config::default();
        let guard = SafetyGuard::new(&paths, &cfg);

        // Mixed-case 'Steam' dir + alias 'BraveSoftware' -> 'brave-bin'
        std::fs::create_dir_all(paths.data_dir.join("Steam")).unwrap();
        std::fs::write(paths.data_dir.join("Steam/steam.dat"), vec![1u8; 3000]).unwrap();
        std::fs::create_dir_all(paths.config_dir.join("BraveSoftware")).unwrap();
        std::fs::write(paths.config_dir.join("BraveSoftware/prefs"), vec![4u8; 800]).unwrap();
        std::fs::create_dir_all(paths.config_dir.join("systemd/user")).unwrap();
        std::fs::create_dir_all(paths.config_dir.join("discord")).unwrap();
        std::fs::write(paths.config_dir.join("discord/cfg"), vec![2u8; 1000]).unwrap();
        std::fs::create_dir_all(paths.home.join(".var/app/com.discordapp.Discord")).unwrap();
        std::fs::write(
            paths.home.join(".var/app/com.discordapp.Discord/data"),
            vec![3u8; 500],
        )
        .unwrap();

        struct MixedRunner {
            flatpak_list_calls: AtomicUsize,
        }
        impl CommandRunner for MixedRunner {
            fn is_available(&self, program: &str) -> bool {
                matches!(program, "pacman" | "flatpak")
            }
            fn run(&self, program: &str, args: &[&str]) -> Result<CommandOutput> {
                match (program, args) {
                    ("pacman", ["-Qq"]) => Ok(CommandOutput {
                        status_code: 0,
                        stdout: "steam\nsystemd\ndiscord\nbrave-bin\n".into(),
                        stderr: String::new(),
                    }),
                    ("pacman", ["-Qi", "steam"]) => Ok(CommandOutput {
                        status_code: 0,
                        stdout: "Name : steam\n".into(),
                        stderr: String::new(),
                    }),
                    ("pacman", ["-Qi", "brave-bin"]) => Ok(CommandOutput {
                        status_code: 0,
                        stdout: "Name : brave-bin\n".into(),
                        stderr: String::new(),
                    }),
                    ("pacman", ["-Qi", "discord"]) => Ok(CommandOutput {
                        status_code: 0,
                        stdout: "Name : discord\n".into(),
                        stderr: String::new(),
                    }),
                    ("flatpak", ["list", "--app", "--columns=application,name"]) => {
                        self.flatpak_list_calls.fetch_add(1, Ordering::Relaxed);
                        Ok(CommandOutput {
                            status_code: 0,
                            stdout: "com.discordapp.Discord\tDiscord\n".into(),
                            stderr: String::new(),
                        })
                    }
                    _ => Ok(CommandOutput {
                        status_code: 1,
                        stdout: String::new(),
                        stderr: String::new(),
                    }),
                }
            }
        }

        let runner = MixedRunner {
            flatpak_list_calls: AtomicUsize::new(0),
        };
        let cancel = AtomicBool::new(false);
        let apps = scan_apps_sync(&paths, &cfg, &guard, &runner, false, &cancel, &mut |_| {});

        // flatpak list must only be called ONCE (cached across apps)
        assert_eq!(runner.flatpak_list_calls.load(Ordering::Relaxed), 1);

        // systemd infra must not show up as an app
        assert!(!apps.iter().any(|a| a.name == "systemd"));

        // Mixed-case 'Steam' resolves lowercase 'steam' pacman package
        let steam = apps
            .iter()
            .find(|a| a.name == "steam")
            .expect("expected steam resolved from Steam dir");
        assert_eq!(steam.manager, "pacman");
        assert_eq!(steam.packages.len(), 1);
        assert_eq!(steam.total_bytes, 3000);

        let brave = apps
            .iter()
            .find(|a| a.name == "brave-bin")
            .expect("expected brave-bin matched via BraveSoftware alias");
        assert_eq!(brave.total_bytes, 800);

        // discord (pacman + flatpak + ~/.config/discord + ~/.var/app/...) appears ONCE, not duplicated
        let discord_hits: Vec<_> = apps
            .iter()
            .filter(|a| a.name.to_ascii_lowercase().contains("discord"))
            .collect();
        assert_eq!(discord_hits.len(), 1);
        assert_eq!(discord_hits[0].total_bytes, 1500);
        assert_eq!(discord_hits[0].packages.len(), 2);
    }

    #[test]
    fn scan_apps_sync_batches_pacman_sizes_untouched_desktop_apps_and_custom_scan_dirs() {
        use std::sync::atomic::AtomicUsize;

        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let mut cfg = Config::default();
        cfg.paths
            .custom_scan_dirs
            .push("~/.wine/drive_c/Program Files".into());
        let guard = SafetyGuard::new(&paths, &cfg);

        // Untouched native GUI app (blender) with system .desktop and 0 $HOME residuals,
        // plus custom_scan_dirs app (mygame) and 3-column sized flatpak
        std::fs::create_dir_all(paths.system_usr_share.join("applications")).unwrap();
        std::fs::write(
            paths.system_usr_share.join("applications/blender.desktop"),
            "[Desktop Entry]\nName=Blender\nExec=/usr/bin/blender %f\n",
        )
        .unwrap();
        let wine_app = paths.home.join(".wine/drive_c/Program Files/mygame");
        std::fs::create_dir_all(&wine_app).unwrap();
        std::fs::write(wine_app.join("pak.dat"), vec![9u8; 4096]).unwrap();

        struct BatchRunner {
            per_pkg_qi_calls: AtomicUsize,
        }
        impl CommandRunner for BatchRunner {
            fn is_available(&self, program: &str) -> bool {
                matches!(program, "pacman" | "flatpak")
            }
            fn run(&self, program: &str, args: &[&str]) -> Result<CommandOutput> {
                match (program, args) {
                    ("pacman", ["-Qi"]) => Ok(CommandOutput {
                        status_code: 0,
                        stdout: "Name            : blender\nInstalled Size  : 100.00 MiB\nInstall Reason  : Explicitly installed\n\nName            : glibc\nInstalled Size  : 40.00 MiB\nInstall Reason  : Installed as a dependency for another package\n\nName            : mygame\nInstalled Size  : 10.00 KiB\nInstall Reason  : Explicitly installed\n\n".into(),
                        stderr: String::new(),
                    }),
                    ("pacman", ["-Ql"]) => Ok(CommandOutput {
                        status_code: 0,
                        stdout: "blender /usr/bin/blender\nblender /usr/share/applications/blender.desktop\nglibc /usr/lib/libc.so.6\n".into(),
                        stderr: String::new(),
                    }),
                    ("pacman", ["-Qi", _]) => {
                        self.per_pkg_qi_calls.fetch_add(1, Ordering::Relaxed);
                        Ok(CommandOutput {
                            status_code: 1,
                            stdout: String::new(),
                            stderr: String::new(),
                        })
                    }
                    ("flatpak", ["list", "--app", "--columns=application,name,size"]) => Ok(CommandOutput {
                        status_code: 0,
                        stdout: "org.gimp.GIMP\tGNU Image Manipulation Program\t500.0 MB\n".into(),
                        stderr: String::new(),
                    }),
                    _ => Ok(CommandOutput {
                        status_code: 1,
                        stdout: String::new(),
                        stderr: String::new(),
                    }),
                }
            }
        }

        let runner = BatchRunner {
            per_pkg_qi_calls: AtomicUsize::new(0),
        };
        let cancel = AtomicBool::new(false);
        let apps = scan_apps_sync(&paths, &cfg, &guard, &runner, false, &cancel, &mut |_| {});

        assert_eq!(runner.per_pkg_qi_calls.load(Ordering::Relaxed), 0);
        assert!(!apps.iter().any(|a| a.name == "glibc"));

        let gimp = apps.iter().find(|a| a.name == "org.gimp.GIMP").unwrap();
        assert_eq!(gimp.pkg_bytes, 500_000_000);
        assert_eq!(gimp.total_bytes, 500_000_000);

        let blender = apps.iter().find(|a| a.name == "blender").unwrap();
        assert_eq!(blender.pkg_bytes, 100 * 1024 * 1024);
        assert_eq!(blender.residual_bytes, 0);
        assert_eq!(blender.total_bytes, 100 * 1024 * 1024);

        let mygame = apps.iter().find(|a| a.name == "mygame").unwrap();
        assert_eq!(mygame.pkg_bytes, 10 * 1024);
        assert_eq!(mygame.residual_bytes, 4096);
        assert_eq!(mygame.total_bytes, 10 * 1024 + 4096);
    }

    #[test]
    fn scan_apps_sync_batches_apt_rpm_and_snap_sizes_and_bridges_wm_class() {
        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let cfg = Config::default();
        let guard = SafetyGuard::new(&paths, &cfg);

        // System .desktop with StartupWMClass=Code bridging package `code` -> ~/.config/Code
        std::fs::create_dir_all(paths.system_usr_share.join("applications")).unwrap();
        std::fs::write(
            paths.system_usr_share.join("applications/code.desktop"),
            "[Desktop Entry]\nName=Visual Studio Code\nExec=/usr/bin/code %F\nStartupWMClass=Code\n",
        )
        .unwrap();
        std::fs::create_dir_all(paths.config_dir.join("Code")).unwrap();
        std::fs::write(paths.config_dir.join("Code/User.json"), vec![1u8; 256]).unwrap();

        // Snap package with .snap squashfs file under var/lib/snapd/snaps
        std::fs::create_dir_all(paths.system_var.join("lib/snapd/snaps")).unwrap();
        std::fs::write(
            paths.system_var.join("lib/snapd/snaps/spotify_123.snap"),
            vec![2u8; 8192],
        )
        .unwrap();

        struct MultiBatchRunner;
        impl CommandRunner for MultiBatchRunner {
            fn is_available(&self, program: &str) -> bool {
                matches!(
                    program,
                    "dpkg-query" | "apt-get" | "apt-mark" | "dnf" | "rpm" | "snap"
                )
            }
            fn run(&self, program: &str, args: &[&str]) -> Result<CommandOutput> {
                match (program, args) {
                    (
                        "dpkg-query",
                        [
                            "-W",
                            "-f=${db:Status-Status}\\t${Package}\\t${Installed-Size}\\n",
                        ],
                    ) => Ok(CommandOutput {
                        status_code: 0,
                        stdout: "installed\tcode\t100\nconfig-files\tremovedpkg\t50\n".into(),
                        stderr: String::new(),
                    }),
                    ("apt-mark", ["showmanual"]) => Ok(CommandOutput {
                        status_code: 0,
                        stdout: "code:amd64\n".into(),
                        stderr: String::new(),
                    }),
                    ("rpm", ["-qa", "--qf", "%{NAME}\\t%{SIZE}\\n"]) => Ok(CommandOutput {
                        status_code: 0,
                        stdout: "gimp\t20480\npython3\t40960\n".into(),
                        stderr: String::new(),
                    }),
                    ("snap", ["list"]) => Ok(CommandOutput {
                        status_code: 0,
                        stdout: "Name Version Rev\nspotify 1.2 123\n".into(),
                        stderr: String::new(),
                    }),
                    _ => Ok(CommandOutput {
                        status_code: 1,
                        stdout: String::new(),
                        stderr: String::new(),
                    }),
                }
            }
        }

        // System .desktop for gimp + interpreter-launched .desktop that must NOT hijack python3
        std::fs::write(
            paths.system_usr_share.join("applications/gimp.desktop"),
            "[Desktop Entry]\nName=GIMP\nExec=gimp\n",
        )
        .unwrap();
        std::fs::write(
            paths.system_usr_share.join("applications/myapplet.desktop"),
            "[Desktop Entry]\nName=MyApplet\nExec=python3 /usr/share/myapplet/run.py\nStartupWMClass=MyApplet\n",
        )
        .unwrap();

        let cancel = AtomicBool::new(false);
        let apps = scan_apps_sync(
            &paths,
            &cfg,
            &guard,
            &MultiBatchRunner,
            false,
            &cancel,
            &mut |_| {},
        );

        let code = apps.iter().find(|a| a.name == "code").unwrap();
        assert_eq!(code.pkg_bytes, 100 * 1024);
        assert_eq!(code.residual_bytes, 256);

        let gimp = apps.iter().find(|a| a.name == "gimp").unwrap();
        assert_eq!(gimp.pkg_bytes, 20480);

        let spotify = apps.iter().find(|a| a.name == "spotify").unwrap();
        assert_eq!(spotify.pkg_bytes, 8192);
        assert!(!apps.iter().any(|a| a.name == "python3"));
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
