use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};

use crate::backup;
use crate::paths::SystemPaths;
use crate::safety::SafetyGuard;
use crate::ui::tui::model::{Popup, TuiState};

use super::super::worker::{
    done_msg, restored_overlaps_scan_root, spawn_action_worker, validate_targets_deletable,
};
use super::super::{ActionMessage, ActionOutcome};

pub(in crate::ui::tui::actions) fn execute_restore_backup_step(
    archive_path: &std::path::Path,
    guard: &SafetyGuard,
) -> (Option<backup::RestoreReport>, Option<String>) {
    match backup::restore_backup_with_policy(
        archive_path,
        guard,
        false,
        backup::RestoreConflictPolicy::Overwrite,
    ) {
        Ok(report) => (Some(report), None),
        Err(err) => (None, Some(err.to_string())),
    }
}

pub(in crate::ui::tui::actions) fn execute_delete_backups_step(
    tx: &mpsc::Sender<ActionMessage>,
    cancel: &AtomicBool,
    archive_paths: &[PathBuf],
    paths: &SystemPaths,
    guard: &SafetyGuard,
) -> (usize, Option<String>) {
    let mut deleted = 0usize;
    let total = archive_paths.len();
    for (idx, p) in archive_paths.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return (deleted, Some("Operation cancelled by user.".into()));
        }
        let _ = tx.send(ActionMessage::Progress {
            title: "Deleting Backups".into(),
            detail: format!("Removing {}", paths.display_path(p)),
            done: idx,
            total,
        });
        match guard.safe_remove(p) {
            Ok(()) => deleted += 1,
            Err(err) => {
                return (
                    deleted,
                    Some(format!("Failed deleting {}: {err}", paths.display_path(p))),
                );
            }
        }
    }
    (deleted, None)
}

pub(in crate::ui::tui::actions) fn execute_restore_with_prune_option(
    archive_path: &std::path::Path,
    remove_after_restore: bool,
    paths: &SystemPaths,
    guard: &SafetyGuard,
) -> (
    Vec<PathBuf>,
    Vec<PathBuf>,
    Option<Vec<backup::BackupSummary>>,
    Option<String>,
) {
    let (report_opt, err_opt) = execute_restore_backup_step(archive_path, guard);
    let restored = report_opt.map(|r| r.restored_paths).unwrap_or_default();
    if let Some(err) = err_opt {
        return (restored, Vec::new(), None, Some(err));
    }
    if !remove_after_restore {
        return (restored, Vec::new(), None, None);
    }
    let mut removed_archive = Vec::new();
    let prune_err = match guard.safe_remove(archive_path) {
        Ok(()) => {
            removed_archive.push(archive_path.to_path_buf());
            None
        }
        Err(err) => Some(format!(
            "Restored {} path(s), but failed removing archive {}: {err}",
            restored.len(),
            paths.display_path(archive_path)
        )),
    };
    let backups_list = backup::list_backups(paths).ok();
    (restored, removed_archive, backups_list, prune_err)
}

#[allow(clippy::too_many_arguments)]
pub(in crate::ui::tui) fn start_restore_backup_action(
    state: &mut TuiState,
    summary: backup::BackupSummary,
    remove_after_restore: bool,
    paths: &SystemPaths,
    guard: &SafetyGuard,
    action_cancel: &mut Arc<AtomicBool>,
    action_rx: &mut Option<Receiver<ActionMessage>>,
) {
    let paths_c = paths.clone();
    let guard_c = guard.clone();
    let target_label = summary.target.clone();
    spawn_action_worker(
        state,
        "Restoring Rollback Archive",
        &format!("Restoring '{}'...", summary.target),
        summary.entry_count.max(1),
        action_cancel,
        action_rx,
        move |tx, _cancel| {
            let (restored, removed_archive, backups_list, err_opt) =
                execute_restore_with_prune_option(
                    &summary.archive_path,
                    remove_after_restore,
                    &paths_c,
                    &guard_c,
                );
            let _ = tx.send(done_msg(ActionOutcome::RestoreDone {
                target: target_label,
                restored,
                removed_archive,
                backups_list,
                error: err_opt.map(|m| ("Restore Error".into(), m)),
            }));
        },
    );
}

pub(in crate::ui::tui) fn start_delete_backups_action(
    state: &mut TuiState,
    archive_paths: Vec<PathBuf>,
    paths: &SystemPaths,
    guard: &SafetyGuard,
    action_cancel: &mut Arc<AtomicBool>,
    action_rx: &mut Option<Receiver<ActionMessage>>,
) {
    if !validate_targets_deletable(state, &archive_paths, guard) {
        return;
    }
    let paths_c = paths.clone();
    let guard_c = guard.clone();
    let total = archive_paths.len();
    spawn_action_worker(
        state,
        "Deleting Backups",
        "Removing selected .tar.gz archives...",
        total,
        action_cancel,
        action_rx,
        move |tx, cancel| {
            let (deleted_count, err_opt) =
                execute_delete_backups_step(&tx, &cancel, &archive_paths, &paths_c, &guard_c);
            let backups_list = backup::list_backups(&paths_c).ok();
            let _ = tx.send(done_msg(ActionOutcome::DeleteBackupsDone {
                deleted_count,
                deleted_paths: archive_paths.into_iter().take(deleted_count).collect(),
                backups_list,
                error: err_opt.map(|m| ("Backup Delete Error".into(), m)),
            }));
        },
    );
}

pub(in crate::ui::tui::actions) fn apply_restore_done_outcome(
    state: &mut TuiState,
    target: String,
    restored: Vec<PathBuf>,
    removed_archive: Vec<PathBuf>,
    backups_list: Option<Vec<backup::BackupSummary>>,
    error: Option<(String, String)>,
) -> bool {
    apply_backups_list_update(state, backups_list, &removed_archive);
    let overlaps = restored_overlaps_scan_root(state, &restored);
    if let Some((title, msg)) = error {
        state.popup = Popup::Notice {
            title,
            message: msg,
            is_error: true,
        };
    } else if !removed_archive.is_empty() {
        state.status_msg = format!(
            "Restored {} path(s) from '{target}' and removed archive",
            restored.len()
        );
    } else {
        state.status_msg = format!(
            "Restored {} path(s) from '{target}' (archive kept)",
            restored.len()
        );
    }
    overlaps
}

pub(in crate::ui::tui::actions) fn apply_backups_list_update(
    state: &mut TuiState,
    backups_list: Option<Vec<backup::BackupSummary>>,
    deleted_paths: &[PathBuf],
) {
    if let Some(list) = backups_list {
        state.backups = list;
        state.backups_loaded = true;
        let valid: HashSet<PathBuf> = state
            .backups
            .iter()
            .map(|b| b.archive_path.clone())
            .collect();
        state.marked_backups.retain(|p| valid.contains(p));
        state.clamp_cursor();
    }
    if !deleted_paths.is_empty() {
        state.remove_deleted_paths(deleted_paths);
    }
}
