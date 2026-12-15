mod ops;
mod outcome;
mod purge;
mod worker;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};

use crate::backup;
use crate::paths::SystemPaths;
use crate::pkgmanager::{PathOwner, RealCommandRunner, find_path_owners};
use crate::process::RunningProcess;
use crate::safety::SafetyGuard;
use crate::scanner::references::ConfigReference;
use crate::trash::{self as sys_trash, TrashItem};
use crate::ui::tui::model::TuiState;
use crate::ui::tui::scanner_bg::{AppFootprint, ScanMessage, spawn_fs_scan};

pub(super) use ops::{
    run_sudo_remove_action, start_delete_action, start_delete_backups_action,
    start_empty_trash_action, start_health_clean_action, start_restore_backup_action,
    start_trash_action, start_trash_delete_action, start_trash_restore_action,
};
pub(super) use outcome::handle_action_outcome;
pub(super) use purge::{
    collect_purge_config_refs, collect_purge_preflight, start_batch_purge_action,
    start_purge_app_action,
};

pub(super) enum ActionMessage {
    Progress {
        title: String,
        detail: String,
        done: usize,
        total: usize,
    },
    Done(Box<ActionOutcome>),
}

pub(super) enum BgLoadMessage {
    TrashLoaded(std::result::Result<Vec<TrashItem>, String>),
    BackupsLoaded(std::result::Result<Vec<backup::BackupSummary>, String>),
    BackupInspected {
        summary: backup::BackupSummary,
        entries: std::result::Result<Vec<PathBuf>, String>,
    },
    RestorePrepared {
        req_id: u64,
        summary: backup::BackupSummary,
        collisions: std::result::Result<Vec<PathBuf>, String>,
    },
    PathOwnerLoaded {
        target_path: PathBuf,
        owners: Vec<PathOwner>,
    },
    PurgePrepared {
        req_id: u64,
        app_name: String,
        procs: Vec<RunningProcess>,
        required_by: Vec<String>,
        removal_preview: Vec<String>,
        references: Vec<ConfigReference>,
    },
    BatchPurgePrepared {
        req_id: u64,
        app_names: Vec<String>,
        procs: Vec<RunningProcess>,
        required_by: Vec<String>,
        removal_preview: Vec<String>,
        references: Vec<ConfigReference>,
    },
}

pub(super) fn spawn_bg_trash_load(paths: SystemPaths) -> Receiver<BgLoadMessage> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let res = sys_trash::list_trash(&paths).map_err(|e| e.to_string());
        let _ = tx.send(BgLoadMessage::TrashLoaded(res));
    });
    rx
}

pub(super) fn spawn_bg_backups_load(paths: SystemPaths) -> Receiver<BgLoadMessage> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let res = backup::list_backups(&paths).map_err(|e| e.to_string());
        let _ = tx.send(BgLoadMessage::BackupsLoaded(res));
    });
    rx
}

pub(super) fn spawn_bg_backup_inspect(summary: backup::BackupSummary) -> Receiver<BgLoadMessage> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let entries = backup::inspect_backup(&summary.archive_path)
            .map(|m| m.entries.into_iter().map(|e| e.original_path).collect())
            .map_err(|e| e.to_string());
        let _ = tx.send(BgLoadMessage::BackupInspected { summary, entries });
    });
    rx
}

pub(super) fn spawn_bg_restore_prepare(
    req_id: u64,
    summary: backup::BackupSummary,
    guard: SafetyGuard,
) -> Receiver<BgLoadMessage> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let collisions = backup::detect_restore_collisions(&summary.archive_path, &guard)
            .map_err(|err| err.to_string());
        let _ = tx.send(BgLoadMessage::RestorePrepared {
            req_id,
            summary,
            collisions,
        });
    });
    rx
}

pub(super) fn spawn_bg_path_owner(
    target_path: PathBuf,
    paths: SystemPaths,
) -> Receiver<BgLoadMessage> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let runner = RealCommandRunner::from_paths(&paths);
        let owners = find_path_owners(&target_path, &runner, &paths);
        let _ = tx.send(BgLoadMessage::PathOwnerLoaded {
            target_path,
            owners,
        });
    });
    rx
}

pub(super) fn spawn_bg_purge_prepare(
    req_id: u64,
    apps: Vec<AppFootprint>,
    app_name: String,
    paths: SystemPaths,
) -> Receiver<BgLoadMessage> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let names = std::slice::from_ref(&app_name);
        let (procs, required_by, removal_preview) = collect_purge_preflight(&apps, names, &paths);
        let references = collect_purge_config_refs(&apps, names, &paths);
        let _ = tx.send(BgLoadMessage::PurgePrepared {
            req_id,
            app_name,
            procs,
            required_by,
            removal_preview,
            references,
        });
    });
    rx
}

pub(super) fn spawn_bg_batch_purge_prepare(
    req_id: u64,
    apps: Vec<AppFootprint>,
    app_names: Vec<String>,
    paths: SystemPaths,
) -> Receiver<BgLoadMessage> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let (procs, required_by, removal_preview) =
            collect_purge_preflight(&apps, &app_names, &paths);
        let references = collect_purge_config_refs(&apps, &app_names, &paths);
        let _ = tx.send(BgLoadMessage::BatchPurgePrepared {
            req_id,
            app_names,
            procs,
            required_by,
            removal_preview,
            references,
        });
    });
    rx
}

pub(super) fn trigger_fs_rescan(
    state: &mut TuiState,
    paths: &SystemPaths,
    fs_cancel: &mut Arc<AtomicBool>,
    fs_rx: &mut Option<Receiver<ScanMessage>>,
) {
    fs_cancel.store(true, Ordering::Relaxed);
    *fs_cancel = Arc::new(AtomicBool::new(false));
    state.pending_fs_target = Some(state.current_dir_path());
    state.fs_scanning = true;
    state.fs_progress = Default::default();
    *fs_rx = Some(spawn_fs_scan(
        state.scan_root.clone(),
        paths.clone(),
        Arc::clone(fs_cancel),
    ));
}

pub(super) enum ActionOutcome {
    Delete {
        removed: Vec<PathBuf>,
        perm_denied: Vec<PathBuf>,
        reclaimed: u64,
        backup_note: String,
        error: Option<(String, String)>,
    },
    PurgeBackupReady {
        app: AppFootprint,
        all_paths: Vec<PathBuf>,
        backup_note: String,
        purge_native: bool,
        stop_procs: Vec<RunningProcess>,
        references: Vec<ConfigReference>,
        clean_mimeapps: bool,
        error: Option<(String, String)>,
    },
    PurgeRemoveDone {
        app: AppFootprint,
        removed: Vec<PathBuf>,
        perm_denied: Vec<PathBuf>,
        reclaimed: u64,
        uninstalled_pkg_bytes: u64,
        backup_note: String,
        purge_native: bool,
        partial_pkg_failure: bool,
        failed_managers: Vec<(&'static str, String)>,
        references: Vec<ConfigReference>,
        clean_mimeapps: bool,
        error: Option<(String, String)>,
    },
    BatchBackupReady {
        apps: Vec<AppFootprint>,
        app_paths: Vec<Vec<PathBuf>>,
        backup_notes: Vec<String>,
        purge_native: bool,
        stop_procs: Vec<RunningProcess>,
        references: Vec<ConfigReference>,
        clean_mimeapps: bool,
        error: Option<(String, String)>,
    },
    BatchRemoveDone {
        purged_apps: Vec<(String, Vec<PathBuf>, bool)>,
        removed_all: Vec<PathBuf>,
        perm_denied: Vec<PathBuf>,
        reclaimed: u64,
        backup_count: usize,
        succeeded_apps: Vec<AppFootprint>,
        references: Vec<ConfigReference>,
        clean_mimeapps: bool,
        error: Option<(String, String)>,
    },
    TrashDone {
        moved: Vec<PathBuf>,
        added_items: Vec<TrashItem>,
        reclaimed: u64,
        error: Option<(String, String)>,
    },
    TrashRestoreDone {
        restored: Vec<PathBuf>,
        restored_ids: Vec<String>,
        error: Option<(String, String)>,
    },
    TrashDeleteDone {
        deleted_count: usize,
        deleted_ids: Vec<String>,
        error: Option<(String, String)>,
    },
    TrashEmptyDone {
        removed_count: usize,
        reclaimed: u64,
        error: Option<(String, String)>,
    },
    RestoreDone {
        target: String,
        restored: Vec<PathBuf>,
        removed_archive: Vec<PathBuf>,
        backups_list: Option<Vec<backup::BackupSummary>>,
        error: Option<(String, String)>,
    },
    DeleteBackupsDone {
        deleted_count: usize,
        deleted_paths: Vec<PathBuf>,
        backups_list: Option<Vec<backup::BackupSummary>>,
        error: Option<(String, String)>,
    },
    HealthCleanDone {
        completed_ids: Vec<String>,
        deleted_paths: Vec<PathBuf>,
        reclaimed: u64,
        backup_note: String,
        updated_mimeapps: Option<Vec<ConfigReference>>,
        error: Option<(String, String)>,
    },
}

#[cfg(test)]
mod tests;
