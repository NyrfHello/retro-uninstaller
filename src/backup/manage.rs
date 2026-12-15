use flate2::read::GzDecoder;
use std::collections::HashSet;
use std::fs::File;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use tar::Archive;

use crate::cli::BackupsAction;
use crate::commands::AppContext;
use crate::disktree::size::{format_bytes, format_unix_timestamp};
use crate::error::{Result, SmflError};
use crate::paths::SystemPaths;
use crate::ui::prompt::ask_yes_no;

use super::create::{BackupManifest, BackupSummary, MANIFEST_NAME, parse_manifest_from_entry};

pub fn inspect_backup(archive_path: &Path) -> Result<BackupManifest> {
    match std::fs::symlink_metadata(archive_path) {
        Ok(m) if m.file_type().is_symlink() => {
            return Err(SmflError::SafetyViolation {
                path: archive_path.to_path_buf(),
                reason: "refusing to inspect symlink backup archive".into(),
            });
        }
        Ok(m) if !m.is_file() => {
            return Err(SmflError::InvalidTarget(format!(
                "'{}' is not a regular .tar.gz rollback archive",
                archive_path.display()
            )));
        }
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(SmflError::NotFound(format!(
                "backup archive not found: {}",
                archive_path.display()
            )));
        }
        Err(e) => return Err(SmflError::Io(e)),
    }
    let file = File::open(archive_path)?;
    let dec = GzDecoder::new(file);
    let mut archive = Archive::new(dec);

    for entry_res in archive.entries()? {
        let entry = entry_res?;
        let path = entry.path()?;
        if path.as_ref() == Path::new(MANIFEST_NAME) {
            return parse_manifest_from_entry(entry);
        }
    }

    Err(SmflError::Restore(
        "backup archive is missing .smfl-manifest.json".into(),
    ))
}

pub(super) fn inspect_backup_for_listing(archive_path: &Path) -> Result<BackupManifest> {
    inspect_backup(archive_path)
}

fn is_backup_archive_file(path: &Path, meta: &std::fs::Metadata) -> bool {
    !meta.file_type().is_symlink()
        && meta.is_file()
        && path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.ends_with(".tar.gz"))
}

fn all_backup_dirs(paths: &SystemPaths) -> Vec<PathBuf> {
    let primary = paths.backup_dir();
    let legacy = paths.legacy_backup_dir();
    if legacy != primary {
        vec![primary, legacy]
    } else {
        vec![primary]
    }
}

/// Lists rollback `.tar.gz` archives in `paths.backup_dir()` (and any legacy archives under `~/.cache/smfl/backups`), sorted newest-first.
pub fn list_backups(paths: &SystemPaths) -> Result<Vec<BackupSummary>> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for dir in all_backup_dirs(paths) {
        if !dir.exists() {
            continue;
        }
        for entry in std::fs::read_dir(&dir)? {
            let entry = entry?;
            let path = entry.path();
            if !seen.insert(path.clone()) {
                continue;
            }
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if !is_backup_archive_file(&path, &meta) {
                continue;
            }
            let file_name = entry.file_name().to_string_lossy().into_owned();
            let mtime_secs = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let (target, created_unix_secs, entry_count, inspect_error) =
                match inspect_backup_for_listing(&path) {
                    Ok(m) => (m.target, m.created_unix_secs, m.entries.len(), None),
                    Err(err) => (file_name.clone(), mtime_secs, 0, Some(err.to_string())),
                };
            out.push(BackupSummary {
                archive_path: path,
                file_name,
                target,
                created_unix_secs,
                entry_count,
                archive_size_bytes: meta.len(),
                inspect_error,
            });
        }
    }
    out.sort_by(|a, b| {
        b.created_unix_secs
            .cmp(&a.created_unix_secs)
            .then_with(|| b.file_name.cmp(&a.file_name))
    });
    Ok(out)
}

/// Fast metadata-only count and total bytes of `.tar.gz` archives across stored backup dirs.
pub fn backup_storage_summary(paths: &SystemPaths) -> (usize, u64) {
    let mut count = 0usize;
    let mut total = 0u64;
    let mut seen = HashSet::new();
    for dir in all_backup_dirs(paths) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !seen.insert(path.clone()) {
                continue;
            }
            if let Ok(meta) = std::fs::symlink_metadata(&path)
                && is_backup_archive_file(&path, &meta)
            {
                count += 1;
                total = total.saturating_add(meta.len());
            }
        }
    }
    (count, total)
}

/// Selects backups to prune from a newest-first `BackupSummary` slice.
/// Defaults to keeping the 5 newest backups if neither `keep_newest` nor `older_than_days` is set.
pub fn plan_backup_prune(
    backups_newest_first: &[BackupSummary],
    keep_newest: Option<usize>,
    older_than_days: Option<u64>,
    now_unix_secs: u64,
) -> Vec<&BackupSummary> {
    let effective_keep = if keep_newest.is_none() && older_than_days.is_none() {
        Some(5)
    } else {
        keep_newest
    };
    let cutoff_secs = older_than_days.map(|d| d.saturating_mul(86_400));

    backups_newest_first
        .iter()
        .enumerate()
        .filter(|(idx, b)| {
            if effective_keep.is_some_and(|k| *idx < k) {
                return false;
            }
            if let Some(max_age) = cutoff_secs {
                return now_unix_secs.saturating_sub(b.created_unix_secs) >= max_age;
            }
            true
        })
        .map(|(_, b)| b)
        .collect()
}

/// Executes `smfl backups [list|prune]`.
pub fn execute_backups_cmd<R: BufRead, W: Write>(
    action: Option<BackupsAction>,
    ctx: &mut AppContext<'_, R, W>,
) -> Result<()> {
    match action.unwrap_or(BackupsAction::List) {
        BackupsAction::List => list_backups_cmd(ctx),
        BackupsAction::Prune { keep, older_than } => prune_backups_cmd(keep, older_than, ctx),
    }
}

/// Prints stored rollback backups and total storage size.
pub fn list_backups_cmd<R: BufRead, W: Write>(ctx: &mut AppContext<'_, R, W>) -> Result<()> {
    ctx.printer.banner("SMFL BACKUPS")?;
    let backups = list_backups(ctx.paths)?;
    if backups.is_empty() {
        ctx.printer.info(&format!(
            "No rollback backups found in {}.",
            ctx.paths.display_path(&ctx.paths.backup_dir())
        ))?;
        return Ok(());
    }

    let mut total_bytes = 0u64;
    let mut corrupt_count = 0usize;
    for (idx, b) in backups.iter().enumerate() {
        total_bytes = total_bytes.saturating_add(b.archive_size_bytes);
        if let Some(ref err) = b.inspect_error {
            corrupt_count += 1;
            ctx.printer.line(&format!(
                "  [{:>2}] {}  {:>9}  {} [CORRUPT/UNREADABLE: {}] -> {}",
                idx + 1,
                format_unix_timestamp(b.created_unix_secs),
                format_bytes(b.archive_size_bytes),
                b.target,
                err,
                ctx.paths.display_path(&b.archive_path)
            ))?;
        } else {
            ctx.printer.line(&format!(
                "  [{:>2}] {}  {:>9}  {} ({} path(s)) -> {}",
                idx + 1,
                format_unix_timestamp(b.created_unix_secs),
                format_bytes(b.archive_size_bytes),
                b.target,
                b.entry_count,
                ctx.paths.display_path(&b.archive_path)
            ))?;
        }
    }
    ctx.printer.separator()?;
    ctx.printer.info(&format!(
        "{} backup archive(s), total storage: {}",
        backups.len(),
        format_bytes(total_bytes)
    ))?;
    if corrupt_count > 0 {
        ctx.printer.warn(&format!(
            "{corrupt_count} backup archive(s) could not be read or are missing a valid manifest."
        ))?;
    }
    ctx.printer.substep("Restore: smfl restore <archive>")?;
    ctx.printer
        .substep("Prune old backups: smfl backups prune --keep 5")?;
    Ok(())
}

/// Evaluates and deletes expired rollback backups per retention flags.
pub fn prune_backups_cmd<R: BufRead, W: Write>(
    keep: Option<usize>,
    older_than: Option<u64>,
    ctx: &mut AppContext<'_, R, W>,
) -> Result<()> {
    ctx.printer.banner("SMFL BACKUP PRUNE")?;
    let backups = list_backups(ctx.paths)?;
    if backups.is_empty() {
        ctx.printer.info("No rollback backups found to prune.")?;
        return Ok(());
    }

    let now_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let candidates = plan_backup_prune(&backups, keep, older_than, now_secs);
    if candidates.is_empty() {
        ctx.printer
            .info("All stored rollback backups satisfy the retention rules; nothing to prune.")?;
        return Ok(());
    }

    let total_bytes = candidates
        .iter()
        .fold(0u64, |acc, b| acc.saturating_add(b.archive_size_bytes));
    ctx.printer.warn(&format!(
        "Found {} backup archive(s) eligible for pruning ({}):",
        candidates.len(),
        format_bytes(total_bytes)
    ))?;
    for b in &candidates {
        ctx.printer.substep(&format!(
            "{}  {:>9}  {}",
            format_unix_timestamp(b.created_unix_secs),
            format_bytes(b.archive_size_bytes),
            ctx.paths.display_path(&b.archive_path)
        ))?;
    }

    if ctx.opts.dry_run {
        ctx.printer
            .info("[DRY RUN] Simulation complete. No backups were deleted.")?;
        return Ok(());
    }

    if ctx.should_confirm() {
        let palette = *ctx.printer.palette();
        let ok = ask_yes_no(
            ctx.reader,
            ctx.printer.writer_mut(),
            &format!(
                "Delete {} rollback archive(s) and reclaim {}?",
                candidates.len(),
                format_bytes(total_bytes)
            ),
            false,
            &palette,
        )?;
        if !ok {
            ctx.printer.warn("Aborted. No backups were deleted.")?;
            return Ok(());
        }
    }

    let mut reclaimed = 0u64;
    for b in candidates {
        ctx.guard.safe_remove(&b.archive_path)?;
        reclaimed = reclaimed.saturating_add(b.archive_size_bytes);
        ctx.printer
            .removed(&ctx.paths.display_path(&b.archive_path))?;
    }
    ctx.printer.success(&format!(
        "Pruned old rollback backups, reclaimed {}.",
        format_bytes(reclaimed)
    ))?;
    Ok(())
}
