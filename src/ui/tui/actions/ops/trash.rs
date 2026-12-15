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

pub(in crate::ui::tui::actions) fn execute_trash_targets_items(
    tx: &mpsc::Sender<ActionMessage>,
    cancel: &AtomicBool,
    targets: &[PathBuf],
    paths: &SystemPaths,
    guard: &SafetyGuard,
) -> (Vec<TrashItem>, Option<String>) {
    let mut moved_items = Vec::new();
    let total = targets.len();
    for (idx, p) in targets.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return (moved_items, Some("Operation cancelled by user.".into()));
        }
        let _ = tx.send(ActionMessage::Progress {
            title: "Moving to Trash".into(),
            detail: format!("Trashing {}", paths.display_path(p)),
            done: idx,
            total,
        });
        match trash::move_to_trash(p, paths, guard) {
            Ok(item) => moved_items.push(item),
            Err(err) => {
                return (
                    moved_items,
                    Some(format!("Failed trashing {}: {err}", paths.display_path(p))),
                );
            }
        }
    }
    (moved_items, None)
}

pub(in crate::ui::tui::actions) fn execute_trash_restore_items(
    tx: &mpsc::Sender<ActionMessage>,
    cancel: &AtomicBool,
    items: &[TrashItem],
    paths: &SystemPaths,
    guard: &SafetyGuard,
) -> (Vec<PathBuf>, Vec<String>, Option<String>) {
    let mut restored = Vec::new();
    let mut restored_ids = Vec::new();
    let total = items.len();
    for (idx, item) in items.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return (
                restored,
                restored_ids,
                Some("Operation cancelled by user.".into()),
            );
        }
        let _ = tx.send(ActionMessage::Progress {
            title: "Restoring from Trash".into(),
            detail: format!("Restoring {}", paths.display_path(&item.original_path)),
            done: idx,
            total,
        });
        match trash::restore_trash_item(item, paths, guard) {
            Ok(p) => {
                restored.push(p);
                restored_ids.push(item.id.clone());
            }
            Err(err) => {
                return (
                    restored,
                    restored_ids,
                    Some(format!(
                        "Failed restoring {}: {err}",
                        paths.display_path(&item.original_path)
                    )),
                );
            }
        }
    }
    (restored, restored_ids, None)
}

pub(in crate::ui::tui::actions) fn execute_trash_delete_items(
    tx: &mpsc::Sender<ActionMessage>,
    cancel: &AtomicBool,
    items: &[TrashItem],
    guard: &SafetyGuard,
) -> (Vec<String>, Option<String>) {
    let mut deleted_ids = Vec::new();
    let total = items.len();
    for (idx, item) in items.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return (deleted_ids, Some("Operation cancelled by user.".into()));
        }
        let _ = tx.send(ActionMessage::Progress {
            title: "Deleting from Trash".into(),
            detail: format!("Removing {}", item.id),
            done: idx,
            total,
        });
        match trash::delete_trash_item(item, guard) {
            Ok(()) => deleted_ids.push(item.id.clone()),
            Err(err) => {
                return (
                    deleted_ids,
                    Some(format!("Failed removing {}: {err}", item.id)),
                );
            }
        }
    }
    (deleted_ids, None)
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
            let (added_items, err_opt) =
                execute_trash_targets_items(&tx, &cancel, &targets, &paths_c, &guard_c);
            let moved: Vec<PathBuf> = added_items
                .iter()
                .map(|i| i.original_path.clone())
                .collect();
            let moved_data: Vec<PathBuf> =
                added_items.iter().map(|i| i.data_path.clone()).collect();
            let reclaimed = measure_paths_unique(&moved_data, size_mode);
            let _ = tx.send(done_msg(ActionOutcome::TrashDone {
                moved,
                added_items,
                reclaimed,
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
            let (restored, restored_ids, err_opt) =
                execute_trash_restore_items(&tx, &cancel, &items, &paths_c, &guard_c);
            let _ = tx.send(done_msg(ActionOutcome::TrashRestoreDone {
                restored,
                restored_ids,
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
    let _ = paths;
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
            let (deleted_ids, err_opt) = execute_trash_delete_items(&tx, &cancel, &items, &guard_c);
            let deleted_count = deleted_ids.len();
            let _ = tx.send(done_msg(ActionOutcome::TrashDeleteDone {
                deleted_count,
                deleted_ids,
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
