#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
use std::path::PathBuf;
use std::sync::atomic::Ordering;

use super::super::FsNode;
use super::ctx::{WalkCtx, meta_disk_bytes, meta_mtime_secs, should_skip_virtual_dir};
use crate::error::{Result, SmflError};

pub(super) struct BuildFrame {
    pub(super) path: PathBuf,
    pub(super) name: String,
    pub(super) mtime_secs: u64,
    pub(super) is_hidden: bool,
    pub(super) is_cache: bool,
    pub(super) read_error: bool,
    pub(super) pending: Vec<(PathBuf, String)>,
    children: Vec<FsNode>,
}

pub(super) fn make_leaf_or_push_dir(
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

pub(super) fn finalize_fs_node(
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

pub(super) fn scan_subtree_sync(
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
