pub mod clean;
pub mod purge;
pub mod restore;
pub mod scan;
pub mod tree;
pub mod tui;
pub mod version;

use std::io::{BufRead, Write};
use std::path::PathBuf;

use crate::backup;
use crate::cli::GlobalOpts;
use crate::config::Config;
use crate::disktree::size::{format_bytes, path_size};
use crate::disktree::{DiskNode, RenderOptions};
use crate::error::{Result, SmflError};
use crate::paths::SystemPaths;
use crate::pkgmanager::{CommandRunner, is_effective_root, remove_paths_with_sudo};
use crate::safety::SafetyGuard;
use crate::scanner::{Artifact, ArtifactCategory};
use crate::ui::output::{ArtifactRow, Printer};
use crate::ui::prompt::{ConfirmSelection, ask_purge_confirmation};

pub struct AppContext<'a, R: BufRead, W: Write> {
    pub paths: &'a SystemPaths,
    pub config: &'a Config,
    pub opts: &'a GlobalOpts,
    pub guard: &'a SafetyGuard,
    pub runner: &'a dyn CommandRunner,
    pub printer: Printer<W>,
    pub reader: &'a mut R,
}

impl<R: BufRead, W: Write> AppContext<'_, R, W> {
    pub fn should_backup(&self) -> bool {
        (self.opts.backup || self.config.general.auto_backup) && !self.opts.no_backup
    }

    pub fn should_confirm(&self) -> bool {
        !self.opts.yes && self.config.general.confirm_prompt
    }
}

pub fn execute_removal_plan<R: BufRead, W: Write>(
    target_label: &str,
    artifacts: &[Artifact],
    empty_msg: &str,
    create_backup_archive: bool,
    ctx: &mut AppContext<'_, R, W>,
) -> Result<()> {
    if artifacts.is_empty() {
        ctx.printer.info(empty_msg)?;
        return Ok(());
    }

    ctx.printer.warn(&format!(
        "Found {} leftover path(s) related to '{target_label}':",
        artifacts.len()
    ))?;
    let total_bytes = render_artifacts_and_tree(target_label, artifacts, ctx)?;

    if ctx.opts.dry_run {
        ctx.printer
            .info("[DRY RUN] Simulation complete. No files were deleted.")?;
        return Ok(());
    }

    let total_human = format_bytes(total_bytes);
    let selected = select_artifacts(artifacts, &total_human, ctx)?;
    if selected.is_empty() {
        ctx.printer.warn("Aborted. No files were modified.")?;
        return Ok(());
    }

    let reclaimed = perform_backup_and_delete(target_label, &selected, create_backup_archive, ctx)?;
    ctx.printer.success(&format!(
        "Complete! Reclaimed {} of disk space. System is clean.",
        format_bytes(reclaimed)
    ))?;
    Ok(())
}

pub(crate) fn print_artifact_table<R: BufRead, W: Write>(
    artifacts: &[Artifact],
    ctx: &mut AppContext<'_, R, W>,
) -> Result<u64> {
    let total_bytes: u64 = artifacts
        .iter()
        .fold(0u64, |acc, a| acc.saturating_add(a.size_bytes));

    let size_strings: Vec<String> = artifacts
        .iter()
        .map(|a| format_bytes(a.size_bytes))
        .collect();
    let display_paths: Vec<String> = artifacts
        .iter()
        .map(|a| ctx.paths.display_path(&a.path))
        .collect();
    let rows: Vec<ArtifactRow<'_>> = artifacts
        .iter()
        .enumerate()
        .map(|(i, a)| ArtifactRow {
            kind: a.category.label(),
            size: &size_strings[i],
            path: &display_paths[i],
        })
        .collect();

    let total_human = format_bytes(total_bytes);
    ctx.printer.artifact_table(&rows, &total_human)?;
    if ctx.opts.verbose {
        for (i, a) in artifacts.iter().enumerate() {
            ctx.printer
                .substep(&format!("{} -> {}", display_paths[i], a.reason))?;
        }
    }
    Ok(total_bytes)
}

pub(crate) fn render_artifacts_and_tree<R: BufRead, W: Write>(
    target_label: &str,
    artifacts: &[Artifact],
    ctx: &mut AppContext<'_, R, W>,
) -> Result<u64> {
    let total_bytes = print_artifact_table(artifacts, ctx)?;

    if ctx.opts.tree {
        let roots: Vec<(PathBuf, bool)> = artifacts
            .iter()
            .map(|a| (a.path.clone(), a.category == ArtifactCategory::Cache))
            .collect();
        let tree = DiskNode::from_roots(target_label, &roots, ctx.paths)?;
        let palette = *ctx.printer.palette();
        let rendered = tree.render(
            &palette,
            &RenderOptions {
                max_depth: if ctx.opts.verbose { 8 } else { 3 },
                max_children: if ctx.opts.verbose { usize::MAX } else { 25 },
                ..RenderOptions::default()
            },
        );
        ctx.printer.line("")?;
        ctx.printer.line(rendered.trim_end())?;
    }

    Ok(total_bytes)
}

pub(crate) fn perform_backup_if_enabled<R: BufRead, W: Write>(
    target_label: &str,
    selected_paths: &[PathBuf],
    create_backup_archive: bool,
    ctx: &mut AppContext<'_, R, W>,
) -> Result<()> {
    for path in selected_paths {
        ctx.guard.check_deletable(path)?;
    }
    if create_backup_archive {
        match backup::create_backup_checked(target_label, selected_paths, ctx.paths)? {
            backup::BackupOutcome::Created(archive) => {
                ctx.printer.plus(&format!(
                    "Creating safety rollback point in {}",
                    ctx.paths.display_path(&archive)
                ))?;
            }
            backup::BackupOutcome::SkippedSelfContained => {
                ctx.printer.info(&format!(
                    "Skipped rollback backup because target includes {}",
                    ctx.paths.display_path(&ctx.paths.backup_dir())
                ))?;
            }
        }
    }
    Ok(())
}

pub(crate) fn remove_selected_paths<R: BufRead, W: Write>(
    selected_paths: &[PathBuf],
    ctx: &mut AppContext<'_, R, W>,
) -> Result<u64> {
    ctx.printer.plus("Purging artifacts...")?;
    let mut reclaimed = 0u64;
    let mut perm_denied: Vec<(PathBuf, u64)> = Vec::new();
    for path in selected_paths {
        let sz = path_size(path);
        match ctx.guard.safe_remove(path) {
            Ok(()) => {
                reclaimed = reclaimed.saturating_add(sz);
                ctx.printer.removed(&ctx.paths.display_path(path))?;
            }
            Err(SmflError::Io(ref err))
                if err.kind() == std::io::ErrorKind::PermissionDenied
                    && !is_effective_root()
                    && ctx.runner.is_available("sudo") =>
            {
                ctx.guard.check_deletable(path)?;
                perm_denied.push((path.clone(), sz));
            }
            Err(err) => return Err(err),
        }
    }
    if !perm_denied.is_empty() {
        let sudo_paths: Vec<PathBuf> = perm_denied.iter().map(|(p, _)| p.clone()).collect();
        let confirm_sudo = if !ctx.should_confirm() {
            true
        } else {
            let palette = *ctx.printer.palette();
            crate::ui::prompt::ask_yes_no(
                ctx.reader,
                ctx.printer.writer_mut(),
                &format!(
                    "{} root-owned path(s) require sudo. Remove with sudo?",
                    sudo_paths.len()
                ),
                false,
                &palette,
            )?
        };
        if confirm_sudo {
            remove_paths_with_sudo(&sudo_paths, ctx.guard, ctx.runner)?;
            for (path, sz) in perm_denied {
                reclaimed = reclaimed.saturating_add(sz);
                ctx.printer.removed(&ctx.paths.display_path(&path))?;
            }
        } else {
            for (path, _) in perm_denied {
                ctx.printer.warn(&format!(
                    "Skipped root-owned path (needs sudo): {}",
                    ctx.paths.display_path(&path)
                ))?;
            }
        }
    }
    Ok(reclaimed)
}

pub(crate) fn perform_backup_and_delete<R: BufRead, W: Write>(
    target_label: &str,
    selected_paths: &[PathBuf],
    create_backup_archive: bool,
    ctx: &mut AppContext<'_, R, W>,
) -> Result<u64> {
    perform_backup_if_enabled(target_label, selected_paths, create_backup_archive, ctx)?;
    remove_selected_paths(selected_paths, ctx)
}

pub(crate) fn select_artifacts<R: BufRead, W: Write>(
    artifacts: &[Artifact],
    total_human: &str,
    ctx: &mut AppContext<'_, R, W>,
) -> Result<Vec<PathBuf>> {
    if !ctx.should_confirm() {
        return Ok(artifacts.iter().map(|a| a.path.clone()).collect());
    }
    let items: Vec<String> = artifacts
        .iter()
        .map(|a| {
            format!(
                "[{}] {} ({})",
                a.category.label(),
                ctx.paths.display_path(&a.path),
                format_bytes(a.size_bytes)
            )
        })
        .collect();
    let palette = *ctx.printer.palette();
    match ask_purge_confirmation(
        ctx.reader,
        ctx.printer.writer_mut(),
        total_human,
        &items,
        &palette,
    )? {
        ConfirmSelection::All => Ok(artifacts.iter().map(|a| a.path.clone()).collect()),
        ConfirmSelection::None => Ok(Vec::new()),
        ConfirmSelection::Indices(idxs) => Ok(idxs
            .into_iter()
            .filter_map(|i| artifacts.get(i).map(|a| a.path.clone()))
            .collect()),
    }
}
