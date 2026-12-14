use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;

use crate::error::Result;
use crate::paths::SystemPaths;
use crate::pkgmanager::{RealCommandRunner, format_sudo_rm_preview, remove_paths_with_sudo};
use crate::safety::SafetyGuard;
use crate::ui::tui::TerminalGuard;
use crate::ui::tui::model::{Popup, TuiState};

use super::super::worker::{
    done_msg, measure_paths_unique, remove_targets_step, restored_overlaps_scan_root,
    run_backup_step, run_suspended, spawn_action_worker, validate_targets_deletable,
};
use super::super::{ActionMessage, ActionOutcome};

#[allow(clippy::too_many_arguments)]
pub(in crate::ui::tui) fn start_delete_action(
    state: &mut TuiState,
    targets: Vec<PathBuf>,
    label: String,
    do_backup: bool,
    paths: &SystemPaths,
    guard: &SafetyGuard,
    action_cancel: &mut Arc<AtomicBool>,
    action_rx: &mut Option<Receiver<ActionMessage>>,
) {
    if !validate_targets_deletable(state, &targets, guard) {
        return;
    }
    let size_mode = state.size_mode;
    let paths_c = paths.clone();
    let guard_c = guard.clone();
    let total = targets.len();
    let init_detail = if do_backup {
        format!("Backing up {label}...")
    } else {
        format!("Deleting {label}...")
    };
    spawn_action_worker(
        state,
        "Deleting Files",
        &init_detail,
        total,
        action_cancel,
        action_rx,
        move |tx, cancel| {
            let reclaimed = measure_paths_unique(&targets, size_mode);
            let mut backup_note = String::new();
            if do_backup && !targets.is_empty() {
                if cancel.load(Ordering::Relaxed) {
                    let _ = tx.send(done_msg(ActionOutcome::Delete {
                        removed: Vec::new(),
                        perm_denied: Vec::new(),
                        reclaimed: 0,
                        backup_note,
                        error: Some((
                            "Cancelled".into(),
                            "Deletion cancelled before start.".into(),
                        )),
                    }));
                    return;
                }
                let _ = tx.send(ActionMessage::Progress {
                    title: "Deleting Files".into(),
                    detail: format!("Creating .tar.gz rollback backup for {label}..."),
                    done: 0,
                    total,
                });
                match run_backup_step(&label, &targets, &paths_c) {
                    Ok(note) => backup_note = note,
                    Err(err) => {
                        let _ = tx.send(done_msg(ActionOutcome::Delete {
                            removed: Vec::new(),
                            perm_denied: Vec::new(),
                            reclaimed: 0,
                            backup_note,
                            error: Some((
                                "Backup Failed".into(),
                                format!("Aborted deletion because backup failed: {err}"),
                            )),
                        }));
                        return;
                    }
                }
            }
            let step =
                remove_targets_step(&tx, &cancel, "Deleting Files", &targets, &paths_c, &guard_c);
            let reclaimed_actual = if step.perm_denied.is_empty() {
                reclaimed
            } else {
                reclaimed.saturating_sub(measure_paths_unique(&step.perm_denied, size_mode))
            };
            let _ = tx.send(done_msg(ActionOutcome::Delete {
                removed: step.removed,
                perm_denied: step.perm_denied,
                reclaimed: reclaimed_actual,
                backup_note,
                error: step.error.map(|m| ("Deletion Error".into(), m)),
            }));
        },
    );
}

pub(in crate::ui::tui) fn run_sudo_remove_action(
    term: &mut TerminalGuard,
    state: &mut TuiState,
    targets: Vec<PathBuf>,
    paths: &SystemPaths,
    guard: &SafetyGuard,
) -> Result<bool> {
    let runner = RealCommandRunner::from_paths(paths);
    for p in &targets {
        if let Err(err) = guard.check_deletable(p) {
            state.popup = Popup::Notice {
                title: "Safety Guardrail Blocked".into(),
                message: err.to_string(),
                is_error: true,
            };
            return Ok(false);
        }
    }
    let notice = format_sudo_rm_preview(&targets);
    let res = run_suspended(term, Some(&notice), || {
        remove_paths_with_sudo(&targets, guard, &runner)
    });
    match res {
        Ok(()) => {
            let needs_fs_rescan = restored_overlaps_scan_root(state, &targets);
            state.remove_deleted_paths(&targets);
            state.status_msg = format!("Removed {} root-owned path(s) with sudo", targets.len());
            Ok(needs_fs_rescan)
        }
        Err(err) => {
            state.popup = Popup::Notice {
                title: "Sudo Removal Failed".into(),
                message: err.to_string(),
                is_error: true,
            };
            Ok(false)
        }
    }
}
