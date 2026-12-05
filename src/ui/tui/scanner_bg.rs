use std::collections::{BTreeMap, BTreeSet, HashSet};
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::time::{Instant, UNIX_EPOCH};

use crate::config::Config;
use crate::disktree::size::path_size;
use crate::error::{Result, RetroError};
use crate::paths::SystemPaths;
use crate::pkgmanager::standalone::normalized_standalone_base;
use crate::pkgmanager::{
    CommandRunner, InstalledPackage, RealCommandRunner, detect_available, find_matching_packages,
    is_reverse_dns,
};
use crate::safety::SafetyGuard;
use crate::scanner::{
    Artifact, ArtifactCategory, ScanCollector, ScanQuery, sandbox, scan_package_residuals, xdg,
};

const VIRTUAL_KERNEL_ROOTS: &[&str] = &["/proc", "/sys", "/dev"];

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

struct WalkCtx<'a> {
    paths: &'a SystemPaths,
    cancel: &'a AtomicBool,
    seen_inodes: HashSet<(u64, u64)>,
    progress: ScanProgress,
    last_emit: Instant,
    on_progress: &'a mut dyn FnMut(ScanProgress),
}

impl WalkCtx<'_> {
    fn maybe_emit(&mut self, force: bool, path: &Path) {
        if force
            || self.progress.items_scanned % 128 == 0
            || self.last_emit.elapsed().as_millis() >= 40
        {
            self.progress.current_path = path.to_path_buf();
            (self.on_progress)(self.progress.clone());
            self.last_emit = Instant::now();
        }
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

fn should_skip_virtual_dir(path: &Path) -> bool {
    if VIRTUAL_KERNEL_ROOTS.iter().any(|v| path == Path::new(v)) {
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
    ctx: &mut WalkCtx<'_>,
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
        ctx.progress.errors += 1;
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
        if meta.nlink() > 1 && !ctx.seen_inodes.insert((meta.dev(), meta.ino())) {
            apparent = 0;
            disk = 0;
        }
        if is_symlink {
            apparent = 0;
            disk = 0;
        }
        ctx.progress.items_scanned += 1;
        ctx.progress.apparent_bytes = ctx.progress.apparent_bytes.saturating_add(apparent);
        ctx.progress.disk_bytes = ctx.progress.disk_bytes.saturating_add(disk);
        ctx.maybe_emit(false, &path);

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

    ctx.progress.dirs_scanned += 1;
    ctx.progress.items_scanned += 1;
    ctx.maybe_emit(false, &path);

    let is_cache = crate::disktree::is_cache_dir(&path, true, ctx.paths);
    if should_skip_virtual_dir(&path) {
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
                        ctx.progress.errors += 1;
                        read_error = true;
                    }
                }
            }
        }
        Err(_) => {
            ctx.progress.errors += 1;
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

fn finalize_frame(frame: BuildFrame) -> FsNode {
    let mut apparent_sum = 0u64;
    let mut disk_sum = 0u64;
    let mut item_sum = 1u64;
    let mut max_mtime = frame.mtime_secs;
    for child in &frame.children {
        apparent_sum = apparent_sum.saturating_add(child.apparent_size);
        disk_sum = disk_sum.saturating_add(child.disk_usage);
        item_sum = item_sum.saturating_add(child.item_count);
        max_mtime = max_mtime.max(child.mtime_secs);
    }
    FsNode {
        name: frame.name,
        path: frame.path,
        apparent_size: apparent_sum,
        disk_usage: disk_sum,
        item_count: item_sum,
        mtime_secs: max_mtime,
        is_dir: true,
        is_symlink: false,
        is_hidden: frame.is_hidden,
        is_cache: frame.is_cache,
        read_error: frame.read_error,
        children: frame.children,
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

    let mut ctx = WalkCtx {
        paths,
        cancel,
        seen_inodes: HashSet::new(),
        progress: ScanProgress::default(),
        last_emit: Instant::now(),
        on_progress,
    };
    ctx.maybe_emit(true, root);

    let mut stack: Vec<BuildFrame> = Vec::new();
    let mut finished_root: Option<FsNode> = None;

    if let Some(leaf) =
        make_leaf_or_push_dir(root.to_path_buf(), root_name, true, &mut ctx, &mut stack)?
    {
        finished_root = Some(leaf);
    }

    while let Some(top) = stack.last_mut() {
        if ctx.cancel.load(Ordering::Relaxed) {
            return Err(RetroError::NotFound("scan cancelled".into()));
        }
        if let Some((child_path, child_name)) = top.pending.pop() {
            if let Some(leaf) =
                make_leaf_or_push_dir(child_path, child_name, false, &mut ctx, &mut stack)?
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

    let root_node = finished_root.ok_or_else(|| RetroError::NotFound("empty scan".into()))?;
    ctx.maybe_emit(true, root);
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
    let mut query_keys: BTreeMap<String, String> = BTreeMap::new();

    on_progress(AppsScanProgress {
        current_label: "Discovering installed apps & packages...".into(),
        scanned: 0,
        total: 1,
    });

    let mut known_installed: BTreeSet<String> = BTreeSet::new();
    for mgr in detect_available(runner) {
        if cancel.load(Ordering::Relaxed) {
            return Vec::new();
        }
        let mgr_name = mgr.name();
        let names = mgr.list_installed_names(runner, paths);
        for raw in names {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            let lower = trimmed.to_ascii_lowercase();
            known_installed.insert(lower.clone());
            if is_reverse_dns(&lower)
                && let Some(last) = lower.rsplit('.').next()
                && last.len() >= 2
            {
                known_installed.insert(last.to_string());
            }
            if mgr_name == "standalone" {
                let base = normalized_standalone_base(trimmed);
                if !base.is_empty() {
                    query_keys.entry(base.clone()).or_insert(base);
                }
            } else if mgr_name == "snap" {
                query_keys
                    .entry(lower)
                    .or_insert_with(|| trimmed.to_string());
            } else if mgr_name == "flatpak" && is_reverse_dns(trimmed) {
                query_keys
                    .entry(lower)
                    .or_insert_with(|| trimmed.to_string());
            }
        }
    }

    // Match on-disk XDG/sandbox directories against installed package names
    for dir in [
        &paths.config_dir,
        &paths.data_dir,
        &paths.cache_dir,
        &paths.home.join(".var/app"),
        &paths.home.join("snap"),
    ] {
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
                if lower == "retro-uninstaller" {
                    continue;
                }
                if known_installed.contains(&lower) {
                    query_keys.entry(lower).or_insert(name);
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
    xdg::scan_orphans(paths, &known_installed, &path_bins, &mut orphan_collector);
    sandbox::scan_orphans(paths, &known_installed, &mut orphan_collector);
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
            total_bytes: 0,
        });
        if !entry.artifacts.iter().any(|a| a.path == art.path) {
            entry.total_bytes = entry.total_bytes.saturating_add(art.size_bytes);
            entry.artifacts.push(art);
        }
    }

    let keys: Vec<String> = query_keys.into_values().collect();
    let total = keys.len().max(1);
    for (idx, name) in keys.into_iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return Vec::new();
        }
        if idx % 5 == 0 || idx + 1 == total {
            on_progress(AppsScanProgress {
                current_label: name.clone(),
                scanned: idx + 1,
                total,
            });
        }
        let pkgs = find_matching_packages(&name, runner, paths);
        let primary_pkg = pkgs.first().cloned();
        let manager_label = if pkgs.is_empty() {
            "native".to_string()
        } else {
            pkgs.iter().map(|p| p.manager).collect::<Vec<_>>().join(",")
        };
        let query = ScanQuery::from_packages(&name, &pkgs);
        let Ok(scan) = scan_package_residuals(&query, paths, config, guard, deep) else {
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

        if artifacts.is_empty() && primary_pkg.is_none() {
            continue;
        }
        if artifacts.is_empty()
            && primary_pkg
                .as_ref()
                .is_some_and(|p| p.manager != "flatpak" && p.manager != "snap")
        {
            continue;
        }

        let canonical_key = primary_pkg
            .as_ref()
            .map(|p| format!("app:{}", p.canonical_id.to_ascii_lowercase()))
            .unwrap_or_else(|| format!("app:{}", name.to_ascii_lowercase()));

        if let Some(existing) = footprints.get_mut(&canonical_key) {
            for art in artifacts {
                if !existing.artifacts.iter().any(|a| a.path == art.path) {
                    existing.total_bytes = existing.total_bytes.saturating_add(art.size_bytes);
                    existing.artifacts.push(art);
                }
            }
            for p in pkgs {
                if !existing
                    .packages
                    .iter()
                    .any(|ep| ep.manager == p.manager && ep.canonical_id == p.canonical_id)
                {
                    existing.packages.push(p);
                }
            }
        } else {
            let display = primary_pkg
                .as_ref()
                .map(|p| p.canonical_id.clone())
                .unwrap_or(name);
            let total_bytes = artifacts
                .iter()
                .fold(0u64, |acc, a| acc.saturating_add(a.size_bytes));
            footprints.insert(
                canonical_key,
                AppFootprint {
                    name: display,
                    manager: manager_label,
                    is_orphan: false,
                    packages: pkgs,
                    artifacts,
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

#[derive(Debug, Clone)]
pub struct HealthScanProgress {
    pub stage_label: String,
    pub step: usize,
    pub total: usize,
}

pub enum HealthScanMessage {
    Progress(HealthScanProgress),
    Finished(Vec<crate::scanner::health::HealthItem>),
    Failed(String),
    Cancelled,
}

pub fn scan_health_sync(
    paths: &SystemPaths,
    config: &Config,
    guard: &SafetyGuard,
    runner: &dyn CommandRunner,
    cancel: &AtomicBool,
    on_progress: &mut dyn FnMut(HealthScanProgress),
) -> std::result::Result<Option<Vec<crate::scanner::health::HealthItem>>, String> {
    if cancel.load(Ordering::Relaxed) {
        return Ok(None);
    }
    on_progress(HealthScanProgress {
        stage_label: "Scanning orphans, broken launchers & caches...".into(),
        step: 1,
        total: 1,
    });
    let items = crate::scanner::health::collect_health_items_with_cancel(
        paths, config, guard, runner, true, false, cancel,
    )
    .map_err(|e| e.to_string())?;
    if cancel.load(Ordering::Relaxed) {
        return Ok(None);
    }
    Ok(Some(items))
}

pub fn spawn_health_scan(
    paths: SystemPaths,
    config: Config,
    guard: SafetyGuard,
    cancel: Arc<AtomicBool>,
) -> Receiver<HealthScanMessage> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let runner = RealCommandRunner::from_paths(&paths);
        let mut emit = |progress| {
            let _ = tx.send(HealthScanMessage::Progress(progress));
        };
        match scan_health_sync(&paths, &config, &guard, &runner, &cancel, &mut emit) {
            Ok(Some(items)) => {
                let _ = tx.send(HealthScanMessage::Finished(items));
            }
            Ok(None) => {
                let _ = tx.send(HealthScanMessage::Cancelled);
            }
            Err(err) => {
                let _ = tx.send(HealthScanMessage::Failed(err));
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
    fn scan_health_sync_collects_health_items_and_respects_cancel() {
        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let cfg = Config::default();
        let guard = SafetyGuard::new(&paths, &cfg);

        std::fs::create_dir_all(paths.data_dir.join("applications")).unwrap();
        std::fs::write(
            paths.data_dir.join("applications/broken.desktop"),
            "[Desktop Entry]\nName=Broken\nExec=/missing/bin/foo\n",
        )
        .unwrap();

        let cancelled = AtomicBool::new(true);
        assert!(
            scan_health_sync(
                &paths,
                &cfg,
                &guard,
                &FakeAppsRunner,
                &cancelled,
                &mut |_| {}
            )
            .unwrap()
            .is_none()
        );

        let active = AtomicBool::new(false);
        let mut updates = 0usize;
        let items = scan_health_sync(&paths, &cfg, &guard, &FakeAppsRunner, &active, &mut |_| {
            updates += 1
        })
        .unwrap()
        .expect("health items");
        assert_eq!(updates, 1);
        assert!(
            items
                .iter()
                .any(|i| i.display_name.ends_with("broken.desktop"))
        );
    }
}
