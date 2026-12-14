use std::collections::HashSet;

use crate::disktree::size::format_bytes;
use crate::trash::TrashItem;
use crate::ui::tui::model::{Popup, TuiState};

use super::super::ActionOutcome;
use super::super::worker::restored_overlaps_scan_root;

fn sync_trash_list(state: &mut TuiState, trash_list: Option<Vec<TrashItem>>) {
    if let Some(list) = trash_list {
        state.trash_items = list;
        state.trash_loaded = true;
        let ids: HashSet<String> = state.trash_items.iter().map(|i| i.id.clone()).collect();
        state.marked_trash.retain(|id| ids.contains(id));
        state.clamp_cursor();
    }
}

pub(super) fn handle_trash_outcome(state: &mut TuiState, outcome: ActionOutcome) -> bool {
    let mut needs_fs_rescan = false;
    match outcome {
        ActionOutcome::TrashDone {
            moved,
            reclaimed,
            trash_list,
            error,
        } => {
            if let Some(list) = trash_list {
                state.trash_items = list;
                state.trash_loaded = true;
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
            trash_list,
            error,
        } => {
            sync_trash_list(state, trash_list);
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
            trash_list,
            error,
        } => {
            sync_trash_list(state, trash_list);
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
