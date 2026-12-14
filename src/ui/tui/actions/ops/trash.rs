use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};

use crate::paths::SystemPaths;
use crate::safety::SafetyGuard;
use crate::trash::{self, TrashItem};
use crate::ui::tui::model::{Popup, TuiState};

use super::super::worker::{done_msg, measure_paths_unique, spawn_action_worker};
use super::super::{ActionMessage, ActionOutcome};

pub(in crate::ui::tui::actions) fn execute_trash_targets_step(
    tx: &mpsc::Sender<ActionMessage>,
    cancel: &AtomicBool,
    targets: &[PathBuf],
    paths: &SystemPaths,
    guard: &SafetyGuard,
) -> (Vec<PathBuf>, Option<String>) {
    let mut moved = Vec::new();
    let total = targets.len();
    for (idx, p) in targets.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return (moved, Some("Operation cancelled by user.".into()));
        }
        let _ = tx.send(ActionMessage::Progress {
            title: "Moving to Trash".into(),
            detail: format!("Trashing {}", paths.display_path(p)),
            done: idx,
            total,
        });
        match trash::move_to_trash(p, paths, guard) {
            Ok(_) => moved.push(p.clone()),
            Err(err) => {
                return (
                    moved,
                    Some(format!("Failed trashing {}: {err}", paths.display_path(p))),
                );
            }
        }
    }
    (moved, None)
}

pub(in crate::ui::tui::actions) fn execute_trash_restore_step(
    tx: &mpsc::Sender<ActionMessage>,
    cancel: &AtomicBool,
    items: &[TrashItem],
    paths: &SystemPaths,
    guard: &SafetyGuard,
) -> (Vec<PathBuf>, Option<String>) {
    let mut restored = Vec::new();
    let total = items.len();
    for (idx, item) in items.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return (restored, Some("Operation cancelled by user.".into()));
        }
        let _ = tx.send(ActionMessage::Progress {
            title: "Restoring from Trash".into(),
            detail: format!("Restoring {}", paths.display_path(&item.original_path)),
            done: idx,
            total,
        });
        match trash::restore_trash_item(item, paths, guard) {
            Ok(p) => restored.push(p),
            Err(err) => {
                return (
                    restored,
                    Some(format!(
                        "Failed restoring {}: {err}",
                        paths.display_path(&item.original_path)
                    )),
                );
            }
        }
    }
    (restored, None)
}

pub(in crate::ui::tui::actions) fn execute_trash_delete_step(
    tx: &mpsc::Sender<ActionMessage>,
    cancel: &AtomicBool,
    items: &[TrashItem],
    guard: &SafetyGuard,
) -> (usize, Option<String>) {
    let mut deleted = 0usize;
    let total = items.len();
    for (idx, item) in items.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return (deleted, Some("Operation cancelled by user.".into()));
        }
        let _ = tx.send(ActionMessage::Progress {
            title: "Deleting from Trash".into(),
            detail: format!("Removing {}", item.id),
            done: idx,
            total,
        });
        match trash::delete_trash_item(item, guard) {
            Ok(()) => deleted += 1,
            Err(err) => return (deleted, Some(format!("Failed removing {}: {err}", item.id))),
        }
    }
    (deleted, None)
}

pub(in crate::ui::tui::actions) fn execute_empty_trash_step(
    paths: &SystemPaths,
    guard: &SafetyGuard,
) -> (usize, u64, Option<String>) {
    match trash::empty_trash(paths, guard) {
        Ok((cnt, bytes)) => (cnt, bytes, None),
        Err(err) => (0, 0, Some(format!("Failed emptying Trash: {err}"))),
    }
}

pub(in crate::ui::tui) fn start_trash_action(
    state: &mut TuiState,
    targets: Vec<PathBuf>,
    label: String,
    paths: &SystemPaths,
    guard: &SafetyGuard,
    action_cancel: &mut Arc<AtomicBool>,
    action_rx: &mut Option<Receiver<ActionMessage>>,
) {
    for p in &targets {
        if let Err(err) = trash::check_trashable(p, paths, guard) {
            state.popup = Popup::Notice {
                title: "Safety Guard Blocked Trash".into(),
                message: err.to_string(),
                is_error: true,
            };
            return;
        }
    }
    let size_mode = state.size_mode;
    let paths_c = paths.clone();
    let guard_c = guard.clone();
    let total = targets.len();
    spawn_action_worker(
        state,
        "Moving to Trash",
        &format!("Moving {label} to Trash..."),
        total,
        action_cancel,
        action_rx,
        move |tx, cancel| {
            let reclaimed = measure_paths_unique(&targets, size_mode);
            let (moved, err_opt) =
                execute_trash_targets_step(&tx, &cancel, &targets, &paths_c, &guard_c);
            let trash_list = trash::list_trash(&paths_c).ok();
            let _ = tx.send(done_msg(ActionOutcome::TrashDone {
                moved,
                reclaimed,
                trash_list,
                error: err_opt.map(|m| ("Trash Error".into(), m)),
            }));
        },
    );
}

pub(in crate::ui::tui) fn start_trash_restore_action(
    state: &mut TuiState,
    items: Vec<TrashItem>,
    paths: &SystemPaths,
    guard: &SafetyGuard,
    action_cancel: &mut Arc<AtomicBool>,
    action_rx: &mut Option<Receiver<ActionMessage>>,
) {
    let paths_c = paths.clone();
    let guard_c = guard.clone();
    let total = items.len();
    spawn_action_worker(
        state,
        "Restoring from Trash",
        "Restoring selected items...",
        total,
        action_cancel,
        action_rx,
        move |tx, cancel| {
            let (restored, err_opt) =
                execute_trash_restore_step(&tx, &cancel, &items, &paths_c, &guard_c);
            let trash_list = trash::list_trash(&paths_c).ok();
            let _ = tx.send(done_msg(ActionOutcome::TrashRestoreDone {
                restored,
                trash_list,
                error: err_opt.map(|m| ("Trash Restore Error".into(), m)),
            }));
        },
    );
}

pub(in crate::ui::tui) fn start_trash_delete_action(
    state: &mut TuiState,
    items: Vec<TrashItem>,
    paths: &SystemPaths,
    guard: &SafetyGuard,
    action_cancel: &mut Arc<AtomicBool>,
    action_rx: &mut Option<Receiver<ActionMessage>>,
) {
    let paths_c = paths.clone();
    let guard_c = guard.clone();
    let total = items.len();
    spawn_action_worker(
        state,
        "Deleting from Trash",
        "Removing selected items permanently...",
        total,
        action_cancel,
        action_rx,
        move |tx, cancel| {
            let (deleted_count, err_opt) =
                execute_trash_delete_step(&tx, &cancel, &items, &guard_c);
            let trash_list = trash::list_trash(&paths_c).ok();
            let _ = tx.send(done_msg(ActionOutcome::TrashDeleteDone {
                deleted_count,
                trash_list,
                error: err_opt.map(|m| ("Trash Delete Error".into(), m)),
            }));
        },
    );
}

pub(in crate::ui::tui) fn start_empty_trash_action(
    state: &mut TuiState,
    paths: &SystemPaths,
    guard: &SafetyGuard,
    action_cancel: &mut Arc<AtomicBool>,
    action_rx: &mut Option<Receiver<ActionMessage>>,
) {
    let paths_c = paths.clone();
    let guard_c = guard.clone();
    spawn_action_worker(
        state,
        "Emptying Trash",
        "Removing all items in Trash...",
        1,
        action_cancel,
        action_rx,
        move |tx, _cancel| {
            let (removed_count, reclaimed, err_opt) = execute_empty_trash_step(&paths_c, &guard_c);
            let _ = tx.send(done_msg(ActionOutcome::TrashEmptyDone {
                removed_count,
                reclaimed,
                error: err_opt.map(|m| ("Empty Trash Error".into(), m)),
            }));
        },
    );
}
