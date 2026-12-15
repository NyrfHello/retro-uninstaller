mod create;
mod manage;
mod restore;

pub use create::{
    BackupEntry, BackupManifest, BackupOutcome, BackupSummary, MANIFEST_NAME, RestoreReport,
    create_backup, create_backup_checked, targets_overlap_backup_dir,
};
pub use manage::{
    backup_storage_summary, execute_backups_cmd, inspect_backup, list_backups, list_backups_cmd,
    plan_backup_prune, prune_backups_cmd,
};
pub use restore::{
    PreparedRestore, RestoreConflictPolicy, detect_restore_collisions, prepare_restore,
    restore_backup, restore_backup_with_policy, restore_prepared,
};

#[cfg(test)]
mod tests;
