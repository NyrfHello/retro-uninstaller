use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

use crate::backup;
use crate::commands::{AppContext, perform_backup_and_delete};
use crate::disktree::DiskNode;
use crate::disktree::size::{format_bytes, path_size};
use crate::error::Result;
use crate::safety::SafetyGuard;
use crate::scanner::reverse::{format_owners_summary, inspect_path_relations};
use crate::ui::prompt::ask_yes_no;

use super::{TreeTarget, build_tree};

pub(super) fn handle_delete_action<R: BufRead, W: Write>(
    target: &str,
    tree_target: &TreeTarget,
    target_path: PathBuf,
    child_size: u64,
    root_tree: &mut DiskNode,
    ctx: &mut AppContext<'_, R, W>,
) -> Result<()> {
    if let Err(err) = ctx.guard.check_deletable(&target_path) {
        ctx.printer.warn(&err.to_string())?;
        return Ok(());
    }
    let palette = *ctx.printer.palette();
    let confirmed = ask_yes_no(
        ctx.reader,
        ctx.printer.writer_mut(),
        &format!(
            "Delete {} ({})?",
            ctx.paths.display_path(&target_path),
            format_bytes(child_size)
        ),
        false,
        &palette,
    )?;
    if confirmed {
        let should_backup = ctx.should_backup();
        let _ = perform_backup_and_delete(target, &[target_path], should_backup, ctx)?;
        *root_tree = build_tree(tree_target, ctx.paths)?;
    }
    Ok(())
}

pub(super) fn handle_trim_cache<R: BufRead, W: Write>(
    target: &str,
    tree_target: &TreeTarget,
    caches: Vec<PathBuf>,
    root_tree: &mut DiskNode,
    ctx: &mut AppContext<'_, R, W>,
) -> Result<()> {
    if caches.is_empty() {
        ctx.printer
            .info("No trimmable cache directories in current view.")?;
        return Ok(());
    }
    for c in &caches {
        ctx.printer.substep(&format!(
            "{} ({})",
            ctx.paths.display_path(c),
            format_bytes(path_size(c))
        ))?;
    }
    let cache_bytes: u64 = caches.iter().map(|p| path_size(p)).sum();
    let palette = *ctx.printer.palette();
    let confirmed = ask_yes_no(
        ctx.reader,
        ctx.printer.writer_mut(),
        &format!(
            "Trim {} cache location(s) ({})?",
            caches.len(),
            format_bytes(cache_bytes)
        ),
        false,
        &palette,
    )?;
    if confirmed {
        let count = caches.len();
        let should_backup = ctx.should_backup();
        let reclaimed = perform_backup_and_delete(target, &caches, should_backup, ctx)?;
        ctx.printer.plus(&format!(
            "Trimmed {count} cache location(s), reclaimed {}.",
            format_bytes(reclaimed)
        ))?;
        *root_tree = build_tree(tree_target, ctx.paths)?;
    }
    Ok(())
}

pub(super) fn handle_backup_action<R: BufRead, W: Write>(
    target: &str,
    targets: &[PathBuf],
    ctx: &mut AppContext<'_, R, W>,
) -> Result<()> {
    if targets.is_empty() {
        ctx.printer
            .warn("No safe paths available to back up here.")?;
    } else {
        let archive = backup::create_backup(target, targets, ctx.paths)?;
        ctx.printer.plus(&format!(
            "Created rollback archive: {}",
            ctx.paths.display_path(&archive)
        ))?;
    }
    Ok(())
}

pub(super) fn handle_purge_all<R: BufRead, W: Write>(
    target: &str,
    tree_target: &TreeTarget,
    targets: Vec<PathBuf>,
    trail: &mut Vec<PathBuf>,
    root_tree: &mut DiskNode,
    ctx: &mut AppContext<'_, R, W>,
) -> Result<bool> {
    if targets.is_empty() {
        ctx.printer
            .warn("No deletable paths allowed by safety guardrails here.")?;
        return Ok(false);
    }
    let total_bytes: u64 = targets.iter().map(|p| path_size(p)).sum();
    let palette = *ctx.printer.palette();
    let confirmed = ask_yes_no(
        ctx.reader,
        ctx.printer.writer_mut(),
        &format!(
            "Purge all {} path(s) ({}) under current view?",
            targets.len(),
            format_bytes(total_bytes)
        ),
        false,
        &palette,
    )?;
    if confirmed {
        let should_backup = ctx.should_backup();
        let reclaimed = perform_backup_and_delete(target, &targets, should_backup, ctx)?;
        ctx.printer.success(&format!(
            "Purged {} of disk space.",
            format_bytes(reclaimed)
        ))?;
        if trail.is_empty() {
            return Ok(true);
        }
        trail.pop();
        *root_tree = build_tree(tree_target, ctx.paths)?;
    }
    Ok(false)
}

pub(super) fn print_path_relations<R: BufRead, W: Write>(
    path: &Path,
    ctx: &mut AppContext<'_, R, W>,
) -> Result<()> {
    let relations = inspect_path_relations(path, ctx.runner, ctx.paths);
    let display = ctx.paths.display_path(path);
    if relations.owners.is_empty() {
        ctx.printer.substep(&format!(
            "Package owner ({display}): none (outside system package manager)"
        ))?;
    } else {
        ctx.printer.warn(&format!(
            "Package owner ({display}): {}",
            format_owners_summary(&relations.owners, ctx.paths)
        ))?;
    }
    if relations.references.is_empty() {
        ctx.printer
            .substep("Referenced by: none (.desktop / systemd / dotfiles)")?;
    } else {
        ctx.printer.warn("Referenced by:")?;
        for r in &relations.references {
            ctx.printer.substep(&r.format_concise(ctx.paths))?;
        }
    }
    Ok(())
}

pub(super) fn current_deletable_roots(node: &DiskNode, guard: &SafetyGuard) -> Vec<PathBuf> {
    if !node.path.as_os_str().is_empty() {
        if guard.check_deletable(&node.path).is_ok() {
            return vec![node.path.clone()];
        }
        return Vec::new();
    }
    node.children
        .iter()
        .map(|c| c.path.clone())
        .filter(|p| guard.check_deletable(p).is_ok())
        .collect()
}

pub(super) fn ask_entry_index<R: BufRead, W: Write>(
    ctx: &mut AppContext<'_, R, W>,
    child_count: usize,
) -> Result<Option<usize>> {
    let palette = *ctx.printer.palette();
    write!(
        ctx.printer.writer_mut(),
        "{} Enter entry number [1..{child_count}]: ",
        palette.warn("[?]")
    )?;
    ctx.printer.writer_mut().flush()?;
    let mut line = String::new();
    if ctx.reader.read_line(&mut line)? == 0 {
        return Ok(None);
    }
    Ok(line
        .trim()
        .parse::<usize>()
        .ok()
        .filter(|&n| n >= 1 && n <= child_count)
        .map(|n| n - 1))
}
