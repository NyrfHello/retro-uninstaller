use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

use crate::backup::{RestoreConflictPolicy, list_backups_cmd, prepare_restore, restore_prepared};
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
            let in_legacy_dir = ctx.paths.legacy_backup_dir().join(raw_file);
            if std::fs::symlink_metadata(&in_backup_dir).is_ok() {
                in_backup_dir
            } else if std::fs::symlink_metadata(&in_legacy_dir).is_ok() {
                in_legacy_dir
            } else {
                raw_file.to_path_buf()
            }
        } else {
            raw_file.to_path_buf()
        };
    let file = resolved.as_path();

    ctx.printer.banner("SMFL RESTORE")?;
    match std::fs::symlink_metadata(file) {
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err(crate::error::SmflError::SafetyViolation {
                path: file.to_path_buf(),
                reason: "refusing to restore from symlink archive path".into(),
            });
        }
        Ok(meta) if meta.is_dir() => {
            return Err(crate::error::SmflError::InvalidTarget(format!(
                "'{}' is a directory; expected a .tar.gz rollback archive",
                file.display()
            )));
        }
        Ok(meta) if !meta.is_file() => {
            return Err(crate::error::SmflError::InvalidTarget(format!(
                "'{}' is not a regular .tar.gz rollback archive",
                file.display()
            )));
        }
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(crate::error::SmflError::NotFound(format!(
                "backup archive not found: {}",
                file.display()
            )));
        }
        Err(e) => return Err(crate::error::SmflError::Io(e)),
    }
    let prepared = prepare_restore(file, ctx.guard)?;
    let manifest = &prepared.manifest;
    let collisions = &prepared.collisions;

    ctx.printer.info(&format!(
        "Archive target: '{}' ({} entry/entries)",
        manifest.target,
        manifest.entries.len()
    ))?;
    for entry in &manifest.entries {
        ctx.printer
            .substep(&ctx.paths.display_path(&entry.original_path))?;
    }
    if !collisions.is_empty() {
        ctx.printer.warn(&format!(
            "Restoring will overwrite {} existing destination path(s):",
            collisions.len()
        ))?;
        for col in collisions {
            ctx.printer
                .substep(&format!("EXISTS: {}", ctx.paths.display_path(col)))?;
        }
    }

    if ctx.opts.dry_run {
        ctx.printer
            .info("[DRY RUN] Archive verified safely. No files were written.")?;
        return Ok(());
    }

    if ctx.should_confirm() {
        let palette = *ctx.printer.palette();
        let (prompt, default_yes) = if collisions.is_empty() {
            (
                format!(
                    "Restore {} path(s) from rollback archive?",
                    manifest.entries.len()
                ),
                true,
            )
        } else {
            (
                format!(
                    "Overwrite {} existing path(s) and restore {} path(s) from rollback archive?",
                    collisions.len(),
                    manifest.entries.len()
                ),
                false,
            )
        };
        let ok = ask_yes_no(
            ctx.reader,
            ctx.printer.writer_mut(),
            &prompt,
            default_yes,
            &palette,
        )?;
        if !ok {
            ctx.printer.warn("Aborted. No files were restored.")?;
            return Ok(());
        }
    }

    let report = restore_prepared(prepared, ctx.guard, RestoreConflictPolicy::Overwrite)?;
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
