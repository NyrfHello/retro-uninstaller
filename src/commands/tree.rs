use std::io::{BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};

use crate::backup;
use crate::commands::{AppContext, perform_backup_and_delete};
use crate::disktree::size::{format_bytes, path_size};
use crate::disktree::{DiskNode, RenderOptions};
use crate::error::{Result, RetroError};
use crate::pkgmanager::find_matching_packages;
use crate::safety::{SafetyGuard, normalize_lexical};
use crate::scanner::reverse::{format_owners_summary, inspect_path_relations};
use crate::scanner::{ArtifactCategory, ScanQuery, scan_package_residuals};
use crate::ui::prompt::{TreeAction, ask_tree_action, ask_yes_no};

enum TreeTarget {
    Filesystem(PathBuf),
    Package {
        name: String,
        roots: Vec<(PathBuf, bool)>,
    },
}

pub(crate) fn looks_like_path(raw: &str) -> bool {
    raw.contains('/')
        || raw == "."
        || raw == ".."
        || raw.starts_with("./")
        || raw.starts_with("../")
        || raw == "~"
        || raw.starts_with("~/")
}

pub(crate) fn resolve_fs_path(raw: &str, ctx_paths: &crate::paths::SystemPaths) -> Result<PathBuf> {
    let expanded = ctx_paths.expand_tilde(raw);
    let abs = if expanded.is_absolute() {
        expanded
    } else {
        std::env::current_dir()?.join(expanded)
    };
    normalize_lexical(&abs).ok_or_else(|| RetroError::InvalidTarget(raw.to_string()))
}

fn build_tree(target: &TreeTarget, ctx_paths: &crate::paths::SystemPaths) -> Result<DiskNode> {
    match target {
        TreeTarget::Filesystem(path) => {
            DiskNode::from_path(path, Some(ctx_paths.display_path(path)), ctx_paths)
        }
        TreeTarget::Package { name, roots } => DiskNode::from_roots(name, roots, ctx_paths),
    }
}

pub fn execute<R: BufRead, W: Write>(
    target: &str,
    ascii: bool,
    ctx: &mut AppContext<'_, R, W>,
) -> Result<()> {
    if !ascii
        && !ctx.opts.dry_run
        && !ctx.opts.yes
        && std::io::stdin().is_terminal()
        && std::io::stdout().is_terminal()
    {
        return crate::commands::tui::execute_with_hint(Some(target), true, ctx);
    }
    ctx.printer.banner("RETRO-UNINSTALLER DISKTREE")?;

    let tree_target = if looks_like_path(target) {
        TreeTarget::Filesystem(resolve_fs_path(target, ctx.paths)?)
    } else {
        let query_str = SafetyGuard::validate_package_query(target)?;
        let installed = find_matching_packages(query_str, ctx.runner, ctx.paths);
        let scan_query = ScanQuery::from_packages(query_str, &installed);
        let scan =
            scan_package_residuals(&scan_query, ctx.paths, ctx.config, ctx.guard, ctx.opts.deep)?;
        if scan.artifacts.is_empty() && Path::new(target).exists() {
            TreeTarget::Filesystem(resolve_fs_path(target, ctx.paths)?)
        } else {
            let roots = scan
                .artifacts
                .into_iter()
                .map(|a| (a.path, a.category == ArtifactCategory::Cache))
                .collect();
            TreeTarget::Package {
                name: query_str.to_string(),
                roots,
            }
        }
    };

    let mut root_tree = build_tree(&tree_target, ctx.paths)?;
    if root_tree.children.is_empty() && root_tree.path.as_os_str().is_empty() {
        ctx.printer
            .info(&format!("No disk footprint found for '{target}'."))?;
        return Ok(());
    }

    let max_depth = if ctx.opts.verbose { 8 } else { 3 };
    let max_children = if ctx.opts.verbose { usize::MAX } else { 25 };

    if ctx.opts.dry_run || ctx.opts.yes {
        ctx.printer.line(&format!(
            "Analyzing disk footprint for: {target}\nTotal Disk Usage: {} across {} location(s)\n",
            format_bytes(root_tree.size_bytes),
            root_tree.children.len()
        ))?;
        let palette = *ctx.printer.palette();
        let rendered = root_tree.render(
            &palette,
            &RenderOptions {
                max_depth,
                max_children,
                numbered_top_level: false,
                ..RenderOptions::default()
            },
        );
        ctx.printer.line(rendered.trim_end())?;
        if let TreeTarget::Filesystem(ref fs_path) = tree_target {
            print_path_relations(fs_path, ctx)?;
        }
        if ctx.opts.dry_run {
            let caches = root_tree.collect_cache_paths();
            ctx.printer.info(&format!(
                "[DRY RUN] Detected {} trimmable cache location(s).",
                caches.len()
            ))?;
        }
        return Ok(());
    }

    let mut trail: Vec<PathBuf> = Vec::new();
    loop {
        while !trail.is_empty() && root_tree.node_at_paths(&trail).is_none() {
            trail.pop();
        }
        let Some(current) = root_tree.node_at_paths(&trail) else {
            break;
        };

        let location_desc = if current.path.as_os_str().is_empty() {
            current.name.clone()
        } else {
            ctx.paths.display_path(&current.path)
        };
        ctx.printer.line(&format!(
            "\nAnalyzing disk footprint for: {location_desc}\nTotal Disk Usage: {} across {} item(s)\n",
            format_bytes(current.size_bytes),
            current.children.len()
        ))?;

        let palette = *ctx.printer.palette();
        let rendered = current.render(
            &palette,
            &RenderOptions {
                max_depth,
                max_children,
                numbered_top_level: true,
                ..RenderOptions::default()
            },
        );
        ctx.printer.line(rendered.trim_end())?;

        let child_count = current.children.len();
        let action = ask_tree_action(
            ctx.reader,
            ctx.printer.writer_mut(),
            !trail.is_empty(),
            child_count,
            &palette,
        )?;

        match action {
            TreeAction::Exit => break,
            TreeAction::Up => {
                trail.pop();
            }
            TreeAction::Navigate(maybe_idx) => {
                let idx = match maybe_idx {
                    Some(i) => Some(i),
                    None => ask_entry_index(ctx, child_count)?,
                };
                if let Some(i) = idx
                    && let Some(child) = current.children.get(i)
                {
                    if child.is_dir {
                        trail.push(child.path.clone());
                    } else {
                        ctx.printer.info(&format!(
                            "File: {} ({})",
                            ctx.paths.display_path(&child.path),
                            format_bytes(child.size_bytes)
                        ))?;
                        print_path_relations(&child.path, ctx)?;
                    }
                }
            }
            TreeAction::Info(maybe_idx) => {
                let target = match maybe_idx {
                    Some(i) => current
                        .children
                        .get(i)
                        .map(|c| (c.path.clone(), c.size_bytes, c.is_dir)),
                    None if !current.path.as_os_str().is_empty() => {
                        Some((current.path.clone(), current.size_bytes, current.is_dir))
                    }
                    None => None,
                };
                if let Some((inspect_path, cached_size, is_dir)) = target {
                    ctx.printer.info(&format!(
                        "{}: {} ({})",
                        if is_dir { "Dir" } else { "File" },
                        ctx.paths.display_path(&inspect_path),
                        format_bytes(cached_size)
                    ))?;
                    print_path_relations(&inspect_path, ctx)?;
                } else {
                    ctx.printer
                        .info("Enter an item number like `i 1` to inspect a path.")?;
                }
            }
            TreeAction::Delete(i) => {
                if let Some(child) = current.children.get(i) {
                    let target_path = child.path.clone();
                    let child_size = child.size_bytes;
                    if let Err(err) = ctx.guard.check_deletable(&target_path) {
                        ctx.printer.warn(&err.to_string())?;
                        continue;
                    }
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
                        let _ =
                            perform_backup_and_delete(target, &[target_path], should_backup, ctx)?;
                        root_tree = build_tree(&tree_target, ctx.paths)?;
                    }
                }
            }
            TreeAction::TrimCache => {
                let caches: Vec<PathBuf> = current
                    .collect_cache_paths()
                    .into_iter()
                    .filter(|p| ctx.guard.check_deletable(p).is_ok())
                    .collect();
                if caches.is_empty() {
                    ctx.printer
                        .info("No trimmable cache directories in current view.")?;
                    continue;
                }
                for c in &caches {
                    ctx.printer.substep(&format!(
                        "{} ({})",
                        ctx.paths.display_path(c),
                        format_bytes(path_size(c))
                    ))?;
                }
                let cache_bytes: u64 = caches.iter().map(|p| path_size(p)).sum();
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
                    root_tree = build_tree(&tree_target, ctx.paths)?;
                }
            }
            TreeAction::Backup => {
                let targets = current_deletable_roots(current, ctx.guard);
                if targets.is_empty() {
                    ctx.printer
                        .warn("No safe paths available to back up here.")?;
                } else {
                    let archive = backup::create_backup(target, &targets, ctx.paths)?;
                    ctx.printer.plus(&format!(
                        "Created rollback archive: {}",
                        ctx.paths.display_path(&archive)
                    ))?;
                }
            }
            TreeAction::PurgeAll => {
                let targets = current_deletable_roots(current, ctx.guard);
                if targets.is_empty() {
                    ctx.printer
                        .warn("No deletable paths allowed by safety guardrails here.")?;
                    continue;
                }
                let total_bytes: u64 = targets.iter().map(|p| path_size(p)).sum();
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
                    let reclaimed =
                        perform_backup_and_delete(target, &targets, should_backup, ctx)?;
                    ctx.printer.success(&format!(
                        "Purged {} of disk space.",
                        format_bytes(reclaimed)
                    ))?;
                    if trail.is_empty() {
                        break;
                    }
                    trail.pop();
                    root_tree = build_tree(&tree_target, ctx.paths)?;
                }
            }
        }
    }

    Ok(())
}

fn print_path_relations<R: BufRead, W: Write>(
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

fn current_deletable_roots(node: &DiskNode, guard: &SafetyGuard) -> Vec<PathBuf> {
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

fn ask_entry_index<R: BufRead, W: Write>(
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
