use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

use crate::backup::{inspect_backup, list_backups_cmd, restore_backup};
use crate::commands::AppContext;
use crate::error::Result;
use crate::ui::prompt::ask_yes_no;

pub fn execute<R: BufRead, W: Write>(
    file: Option<&Path>,
    list: bool,
    ctx: &mut AppContext<'_, R, W>,
) -> Result<()> {
    if list || file.is_none() {
        return list_backups_cmd(ctx);
    }
    let raw_file = file.expect("checked above");
    let resolved: PathBuf =
        if std::fs::symlink_metadata(raw_file).is_err() && raw_file.components().count() == 1 {
            let in_backup_dir = ctx.paths.backup_dir().join(raw_file);
            if in_backup_dir.exists() {
                in_backup_dir
            } else {
                raw_file.to_path_buf()
            }
        } else {
            raw_file.to_path_buf()
        };
    let file = resolved.as_path();

    ctx.printer.banner("RETRO-UNINSTALLER RESTORE")?;
    if file.is_dir() {
        return Err(crate::error::RetroError::InvalidTarget(format!(
            "'{}' is a directory; expected a .tar.gz rollback archive",
            file.display()
        )));
    }
    let manifest = inspect_backup(file)?;

    ctx.printer.info(&format!(
        "Archive target: '{}' ({} entry/entries)",
        manifest.target,
        manifest.entries.len()
    ))?;
    for entry in &manifest.entries {
        ctx.printer
            .substep(&ctx.paths.display_path(&entry.original_path))?;
    }

    if ctx.opts.dry_run {
        let _ = restore_backup(file, ctx.guard, true)?;
        ctx.printer
            .info("[DRY RUN] Archive verified safely. No files were written.")?;
        return Ok(());
    }

    if ctx.should_confirm() {
        let palette = *ctx.printer.palette();
        let ok = ask_yes_no(
            ctx.reader,
            ctx.printer.writer_mut(),
            &format!(
                "Restore {} path(s) from rollback archive?",
                manifest.entries.len()
            ),
            true,
            &palette,
        )?;
        if !ok {
            ctx.printer.warn("Aborted. No files were restored.")?;
            return Ok(());
        }
    }

    let report = restore_backup(file, ctx.guard, false)?;
    for p in &report.restored_paths {
        ctx.printer
            .plus(&format!("Restored {}", ctx.paths.display_path(p)))?;
    }
    ctx.printer.success(&format!(
        "Restored {} path(s) for '{}'.",
        report.restored_paths.len(),
        report.target
    ))?;
    Ok(())
}
