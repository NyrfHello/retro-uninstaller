use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::Receiver;

use crate::disktree::size::format_bytes;
use crate::error::Result;
use crate::paths::SystemPaths;
use crate::safety::SafetyGuard;
use crate::ui::tui::TerminalGuard;
use crate::ui::tui::model::{Popup, TuiState};

mod purge;
mod trash;

use super::ops::{
    apply_backups_list_update, apply_restore_done_outcome, prune_completed_health_items,
};
use super::purge::{continue_batch_after_backup, continue_purge_after_backup};
use super::worker::finish_with_perm_denied;
use super::{ActionMessage, ActionOutcome};
use purge::{handle_batch_remove_done, handle_purge_remove_done};
use trash::handle_trash_outcome;

pub(in crate::ui::tui) fn handle_action_outcome(
    term: &mut TerminalGuard,
    state: &mut TuiState,
    outcome: ActionOutcome,
    paths: &SystemPaths,
    guard: &SafetyGuard,
    action_cancel: &mut Arc<AtomicBool>,
    action_rx: &mut Option<Receiver<ActionMessage>>,
) -> Result<bool> {
    let mut needs_fs_rescan = false;
    match outcome {
        ActionOutcome::Delete {
            removed,
            perm_denied,
            reclaimed,
            backup_note,
            error,
        } => {
            state.remove_deleted_paths(&removed);
            if !finish_with_perm_denied(state, perm_denied, error, "Deletion Error", paths) {
                state.status_msg = format!(
                    "Removed {} item(s), reclaimed {}{}",
                    removed.len(),
                    format_bytes(reclaimed),
                    backup_note
                );
            }
        }
        ActionOutcome::PurgeBackupReady {
            app,
            all_paths,
            reclaimed,
            backup_note,
            purge_native,
            stop_procs,
            references,
            clean_mimeapps,
            error,
        } => {
            if let Some((title, msg)) = error {
                state.popup = Popup::Notice {
                    title,
                    message: msg,
                    is_error: true,
                };
            } else {
                continue_purge_after_backup(
                    term,
                    state,
                    app,
                    all_paths,
                    reclaimed,
                    backup_note,
                    purge_native,
                    stop_procs,
                    references,
                    clean_mimeapps,
                    paths,
                    guard,
                    action_cancel,
                    action_rx,
                )?;
            }
        }
        ActionOutcome::PurgeRemoveDone {
            app,
            removed,
            perm_denied,
            reclaimed,
            uninstalled_pkg_bytes,
            backup_note,
            purge_native,
            partial_pkg_failure,
            failed_managers,
            references,
            clean_mimeapps,
            error,
        } => handle_purge_remove_done(
            state,
            app,
            removed,
            perm_denied,
            reclaimed,
            uninstalled_pkg_bytes,
            backup_note,
            purge_native,
            partial_pkg_failure,
            failed_managers,
            references,
            clean_mimeapps,
            error,
            paths,
            guard,
        ),
        ActionOutcome::BatchBackupReady {
            apps,
            app_paths,
            reclaimed,
            backup_notes,
            purge_native,
            stop_procs,
            references,
            clean_mimeapps,
            error,
        } => {
            if let Some((title, msg)) = error {
                state.popup = Popup::Notice {
                    title,
                    message: msg,
                    is_error: true,
                };
            } else {
                continue_batch_after_backup(
                    term,
                    state,
                    apps,
                    app_paths,
                    reclaimed,
                    backup_notes,
                    purge_native,
                    stop_procs,
                    references,
                    clean_mimeapps,
                    paths,
                    guard,
                    action_cancel,
                    action_rx,
                )?;
            }
        }
        ActionOutcome::BatchRemoveDone {
            purged_apps,
            removed_all,
            perm_denied,
            reclaimed,
            backup_count,
            succeeded_apps,
            references,
            clean_mimeapps,
            error,
        } => handle_batch_remove_done(
            state,
            purged_apps,
            removed_all,
            perm_denied,
            reclaimed,
            backup_count,
            succeeded_apps,
            references,
            clean_mimeapps,
            error,
            paths,
            guard,
        ),
        trash_outcome @ (ActionOutcome::TrashDone { .. }
        | ActionOutcome::TrashRestoreDone { .. }
        | ActionOutcome::TrashDeleteDone { .. }
        | ActionOutcome::TrashEmptyDone { .. }) => {
            needs_fs_rescan |= handle_trash_outcome(state, trash_outcome);
        }
        ActionOutcome::RestoreDone {
            target,
            restored,
            removed_archive,
            backups_list,
            error,
        } => {
            if apply_restore_done_outcome(
                state,
                target,
                restored,
                removed_archive,
                backups_list,
                error,
            ) {
                needs_fs_rescan = true;
            }
        }
        ActionOutcome::DeleteBackupsDone {
            deleted_count,
            deleted_paths,
            backups_list,
            error,
        } => {
            apply_backups_list_update(state, backups_list, &deleted_paths);
            if let Some((title, msg)) = error {
                state.popup = Popup::Notice {
                    title,
                    message: msg,
                    is_error: true,
                };
            } else {
                state.status_msg = format!("Deleted {deleted_count} rollback archive(s)");
            }
        }
        ActionOutcome::HealthCleanDone {
            completed_ids,
            deleted_paths,
            reclaimed,
            backup_note,
            updated_mimeapps,
            error,
        } => {
            prune_completed_health_items(state, &completed_ids);
            if let Some(fresh_mime) = updated_mimeapps {
                state.replace_broken_mimeapps(fresh_mime);
            }
            if !deleted_paths.is_empty() {
                state.remove_deleted_paths(&deleted_paths);
            }
            if let Some((title, msg)) = error {
                state.popup = Popup::Notice {
                    title,
                    message: msg,
                    is_error: true,
                };
            } else {
                state.status_msg = format!(
                    "Cleaned {} health item(s), reclaimed {}{}",
                    completed_ids.len(),
                    format_bytes(reclaimed),
                    backup_note
                );
            }
        }
    }
    Ok(needs_fs_rescan)
}
