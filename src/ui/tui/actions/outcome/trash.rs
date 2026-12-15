use std::collections::HashSet;

use crate::disktree::size::format_bytes;
use crate::trash;
use crate::ui::tui::model::{Popup, TuiState};

use super::super::ActionOutcome;
use super::super::worker::restored_overlaps_scan_root;

fn remove_trash_ids(state: &mut TuiState, removed_ids: &[String]) {
    if removed_ids.is_empty() {
        return;
    }
    let removed_set: HashSet<&str> = removed_ids.iter().map(String::as_str).collect();
    state
        .trash_items
        .retain(|item| !removed_set.contains(item.id.as_str()));
    state
        .marked_trash
        .retain(|id| !removed_set.contains(id.as_str()));
    state.clamp_cursor();
}

pub(super) fn handle_trash_outcome(state: &mut TuiState, outcome: ActionOutcome) -> bool {
    let mut needs_fs_rescan = false;
    match outcome {
        ActionOutcome::TrashDone {
            moved,
            added_items,
            reclaimed,
            error,
        } => {
            if state.trash_loaded && !added_items.is_empty() {
                let mut seen: HashSet<String> =
                    state.trash_items.iter().map(|i| i.id.clone()).collect();
                for item in added_items {
                    if seen.insert(item.id.clone()) {
                        state.trash_items.push(item);
                    }
                }
                trash::sort_trash_items(&mut state.trash_items);
            }
            if !moved.is_empty() {
                state.remove_deleted_paths(&moved);
            }
            if let Some((title, msg)) = error {
                state.popup = Popup::Notice {
                    title,
                    message: msg,
                    is_error: true,
                };
            } else {
                state.status_msg = format!(
                    "Moved {} item(s) ({}) to Trash",
                    moved.len(),
                    format_bytes(reclaimed)
                );
            }
        }
        ActionOutcome::TrashRestoreDone {
            restored,
            restored_ids,
            error,
        } => {
            remove_trash_ids(state, &restored_ids);
            if restored_overlaps_scan_root(state, &restored) {
                needs_fs_rescan = true;
            }
            if let Some((title, msg)) = error {
                state.popup = Popup::Notice {
                    title,
                    message: msg,
                    is_error: true,
                };
            } else {
                state.status_msg = format!("Restored {} item(s) from Trash", restored.len());
            }
        }
        ActionOutcome::TrashDeleteDone {
            deleted_count,
            deleted_ids,
            error,
        } => {
            remove_trash_ids(state, &deleted_ids);
            if let Some((title, msg)) = error {
                state.popup = Popup::Notice {
                    title,
                    message: msg,
                    is_error: true,
                };
            } else {
                state.status_msg =
                    format!("Deleted {deleted_count} item(s) permanently from Trash");
            }
        }
        ActionOutcome::TrashEmptyDone {
            removed_count,
            reclaimed,
            error,
        } => {
            state.trash_items.clear();
            state.marked_trash.clear();
            state.trash_loaded = true;
            state.clamp_cursor();
            if let Some((title, msg)) = error {
                state.popup = Popup::Notice {
                    title,
                    message: msg,
                    is_error: true,
                };
            } else {
                state.status_msg = format!(
                    "Emptied Trash ({removed_count} item(s), {})",
                    format_bytes(reclaimed)
                );
            }
        }
        _ => {}
    }
    needs_fs_rescan
}
