mod delete_sudo;
mod health;
mod restore;
mod trash;

pub(in crate::ui::tui) use delete_sudo::{run_sudo_remove_action, start_delete_action};
pub(super) use health::prune_completed_health_items;
pub(in crate::ui::tui) use health::start_health_clean_action;
#[cfg(test)]
pub(super) use health::{
    execute_health_clean_outcome, execute_health_clean_outcome_with_errors,
    execute_health_files_and_mimeapps_step,
};
pub(super) use restore::{apply_backups_list_update, apply_restore_done_outcome};
#[cfg(test)]
pub(super) use restore::{
    execute_delete_backups_step, execute_restore_and_prune_archive_step,
    execute_restore_backup_step,
};
pub(in crate::ui::tui) use restore::{start_delete_backups_action, start_restore_backup_action};
#[cfg(test)]
pub(super) use trash::{
    execute_empty_trash_step, execute_trash_delete_step, execute_trash_restore_step,
    execute_trash_targets_step,
};
pub(in crate::ui::tui) use trash::{
    start_empty_trash_action, start_trash_action, start_trash_delete_action,
    start_trash_restore_action,
};
