use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use super::{FsNode, ScanMessage, ScanProgress};
use crate::error::{Result, SmflError};
use crate::paths::SystemPaths;

mod ctx;
#[cfg(test)]
mod tests;
mod walker;

#[cfg(unix)]
use ctx::ShardedIdSet;
use ctx::{AtomicScanStats, WalkCtx};
use walker::{finalize_fs_node, make_leaf_or_push_dir, scan_subtree_sync};

const PARALLEL_SPLIT_DEPTH: usize = 3;
const MAX_SCAN_WORKERS: usize = 8;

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

    let error_abort = AtomicBool::new(false);
    let ctx = WalkCtx {
        scan_root: root,
        paths,
        cancel,
        error_abort: &error_abort,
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
                        if ctx_ref.is_cancelled() {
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
                                ctx_ref.error_abort.store(true, Ordering::Relaxed);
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
            while finished_jobs.load(Ordering::Acquire) < total_jobs && !ctx.is_cancelled() {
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
