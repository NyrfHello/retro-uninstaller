use std::io::{BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};

use crate::commands::AppContext;
use crate::disktree::size::format_bytes;
use crate::disktree::{DiskNode, RenderOptions};
use crate::error::{Result, SmflError};
use crate::pkgmanager::find_matching_packages;
use crate::safety::{SafetyGuard, normalize_lexical};
use crate::scanner::{ArtifactCategory, ScanQuery, scan_package_residuals};

mod interactive;
mod ops;

use interactive::run_interactive_loop;
use ops::print_path_relations;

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
    normalize_lexical(&abs).ok_or_else(|| SmflError::InvalidTarget(raw.to_string()))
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
    ctx.printer.banner("SMFL DISKTREE")?;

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

    let root_tree = build_tree(&tree_target, ctx.paths)?;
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

    run_interactive_loop(
        target,
        &tree_target,
        root_tree,
        max_depth,
        max_children,
        ctx,
    )
}
