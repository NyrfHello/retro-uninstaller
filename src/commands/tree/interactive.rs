use std::io::{BufRead, Write};
use std::path::PathBuf;

use crate::commands::AppContext;
use crate::disktree::size::format_bytes;
use crate::disktree::{DiskNode, RenderOptions};
use crate::error::Result;
use crate::ui::prompt::{TreeAction, ask_tree_action};

use super::TreeTarget;
use super::ops::{
    ask_entry_index, current_deletable_roots, handle_backup_action, handle_delete_action,
    handle_purge_all, handle_trim_cache, print_path_relations,
};

#[allow(clippy::too_many_arguments)]
pub(super) fn run_interactive_loop<R: BufRead, W: Write>(
    target: &str,
    tree_target: &TreeTarget,
    mut root_tree: DiskNode,
    max_depth: usize,
    max_children: usize,
    ctx: &mut AppContext<'_, R, W>,
) -> Result<()> {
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
                let info_target = match maybe_idx {
                    Some(i) => current
                        .children
                        .get(i)
                        .map(|c| (c.path.clone(), c.size_bytes, c.is_dir)),
                    None if !current.path.as_os_str().is_empty() => {
                        Some((current.path.clone(), current.size_bytes, current.is_dir))
                    }
                    None => None,
                };
                if let Some((inspect_path, cached_size, is_dir)) = info_target {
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
                    let path = child.path.clone();
                    let size = child.size_bytes;
                    handle_delete_action(target, tree_target, path, size, &mut root_tree, ctx)?;
                }
            }
            TreeAction::TrimCache => {
                let caches: Vec<PathBuf> = current
                    .collect_cache_paths()
                    .into_iter()
                    .filter(|p| ctx.guard.check_deletable(p).is_ok())
                    .collect();
                handle_trim_cache(target, tree_target, caches, &mut root_tree, ctx)?;
            }
            TreeAction::Backup => {
                let targets = current_deletable_roots(current, ctx.guard);
                handle_backup_action(target, &targets, ctx)?;
            }
            TreeAction::PurgeAll => {
                let targets = current_deletable_roots(current, ctx.guard);
                if handle_purge_all(
                    target,
                    tree_target,
                    targets,
                    &mut trail,
                    &mut root_tree,
                    ctx,
                )? {
                    break;
                }
            }
        }
    }

    Ok(())
}
