use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

use super::TerminalGuard;
use crate::backup;
use crate::disktree::size::format_bytes;
use crate::error::{Result, SmflError};
use crate::paths::SystemPaths;
use crate::pkgmanager::{
    CommandRunner, RealCommandRunner, all_managers, format_sudo_rm_preview, is_effective_root,
    pacman, remove_paths_with_sudo, uninstall_via_manager,
};
use crate::process::{RunningProcess, find_running_processes, stop_processes};
use crate::safety::SafetyGuard;
use crate::scanner::references::{ConfigReference, clean_mimeapps_references};
use crate::scanner::{
    ScanQuery, clean_broken_mimeapps_entries_for_paths, clean_broken_mimeapps_for_paths,
};
use crate::trash::{self, TrashItem};
use crate::ui::tui::model::{HealthEntry, HealthKind, Popup, SizeMode, TuiState};
use crate::ui::tui::scanner_bg::{AppFootprint, ScanMessage, spawn_fs_scan};

fn measure_paths_unique(paths: &[PathBuf], mode: SizeMode) -> u64 {
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt;

    let mut seen = HashSet::new();
    let mut total = 0u64;
    for p in paths {
        let Ok(root_meta) = std::fs::symlink_metadata(p) else {
            continue;
        };
        if root_meta.file_type().is_symlink() || root_meta.is_file() {
            #[cfg(unix)]
            if root_meta.nlink() > 1 && !seen.insert((root_meta.dev(), root_meta.ino())) {
                continue;
            }
            if !root_meta.file_type().is_symlink() {
                let sz = match mode {
                    SizeMode::Apparent => root_meta.len(),
                    #[cfg(unix)]
                    SizeMode::DiskUsage => root_meta.blocks().saturating_mul(512),
                    #[cfg(not(unix))]
                    SizeMode::DiskUsage => root_meta.len(),
                };
                total = total.saturating_add(sz);
            }
            continue;
        }
        for entry in walkdir::WalkDir::new(p)
            .follow_links(false)
            .into_iter()
            .flatten()
        {
            if let Ok(meta) = entry.metadata()
                && meta.is_file()
            {
                #[cfg(unix)]
                if meta.nlink() > 1 && !seen.insert((meta.dev(), meta.ino())) {
                    continue;
                }
                let sz = match mode {
                    SizeMode::Apparent => meta.len(),
                    #[cfg(unix)]
                    SizeMode::DiskUsage => meta.blocks().saturating_mul(512),
                    #[cfg(not(unix))]
                    SizeMode::DiskUsage => meta.len(),
                };
                total = total.saturating_add(sz);
            }
        }
    }
    total
}

pub(super) enum ActionMessage {
    Progress {
        title: String,
        detail: String,
        done: usize,
        total: usize,
    },
    Done(Box<ActionOutcome>),
}

fn done_msg(outcome: ActionOutcome) -> ActionMessage {
    ActionMessage::Done(Box::new(outcome))
}

pub(super) enum BgLoadMessage {
    TrashLoaded(std::result::Result<Vec<TrashItem>, String>),
    BackupsLoaded(std::result::Result<Vec<backup::BackupSummary>, String>),
    BackupInspected {
        summary: backup::BackupSummary,
        entries: std::result::Result<Vec<PathBuf>, String>,
    },
}

pub(super) fn spawn_bg_trash_load(paths: SystemPaths) -> Receiver<BgLoadMessage> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let res = trash::list_trash(&paths).map_err(|e| e.to_string());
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
        reclaimed: u64,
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
        reclaimed: u64,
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
        reclaimed: u64,
        trash_list: Option<Vec<TrashItem>>,
        error: Option<(String, String)>,
    },
    TrashRestoreDone {
        restored: Vec<PathBuf>,
        trash_list: Option<Vec<TrashItem>>,
        error: Option<(String, String)>,
    },
    TrashDeleteDone {
        deleted_count: usize,
        trash_list: Option<Vec<TrashItem>>,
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

fn validate_targets_deletable(
    state: &mut TuiState,
    targets: &[PathBuf],
    guard: &SafetyGuard,
) -> bool {
    for p in targets {
        if let Err(err) = guard.check_deletable(p) {
            state.popup = Popup::Notice {
                title: "Safety Guardrail Blocked".into(),
                message: err.to_string(),
                is_error: true,
            };
            return false;
        }
    }
    true
}

fn spawn_action_worker<F>(
    state: &mut TuiState,
    title: &str,
    detail: &str,
    total: usize,
    action_cancel: &mut Arc<AtomicBool>,
    action_rx: &mut Option<Receiver<ActionMessage>>,
    work: F,
) where
    F: FnOnce(mpsc::Sender<ActionMessage>, Arc<AtomicBool>) + Send + 'static,
{
    action_cancel.store(true, Ordering::Relaxed);
    let cancel = Arc::new(AtomicBool::new(false));
    *action_cancel = Arc::clone(&cancel);
    state.action_running = true;
    state.action_title = title.to_string();
    state.action_detail = detail.to_string();
    state.action_progress = (0, total);
    let (tx, rx) = mpsc::channel();
    *action_rx = Some(rx);
    std::thread::spawn(move || work(tx, cancel));
}

fn run_backup_step(
    label: &str,
    targets: &[PathBuf],
    paths: &SystemPaths,
) -> std::result::Result<String, String> {
    match backup::create_backup_checked(label, targets, paths) {
        Ok(backup::BackupOutcome::Created(arc)) => {
            Ok(format!(" (backup: {})", paths.display_path(&arc)))
        }
        Ok(backup::BackupOutcome::SkippedSelfContained) => {
            Ok(" (backup skipped: target includes backup dir)".into())
        }
        Err(err) => Err(err.to_string()),
    }
}

struct RemoveTargetsResult {
    removed: Vec<PathBuf>,
    perm_denied: Vec<PathBuf>,
    error: Option<String>,
}

fn can_offer_sudo_remove(perm_denied: &[PathBuf], paths: &SystemPaths) -> bool {
    !perm_denied.is_empty()
        && !is_effective_root()
        && RealCommandRunner::from_paths(paths).is_available("sudo")
}

fn run_suspended<F, T>(term: &mut TerminalGuard, cmd_notice: Option<&str>, f: F) -> Result<T>
where
    F: FnOnce() -> Result<T>,
{
    term.suspend()?;
    if let Some(cmd) = cmd_notice {
        eprintln!("[smfl] Running: {cmd}");
    }
    let res = f();
    let resume_res = term.resume();
    if res.is_ok() {
        resume_res?;
    } else {
        let _ = resume_res;
    }
    res
}

fn format_perm_denied_msg(perm_denied: &[PathBuf], paths: &SystemPaths) -> String {
    let shown: Vec<String> = perm_denied
        .iter()
        .take(3)
        .map(|p| paths.display_path(p))
        .collect();
    let suffix = if perm_denied.len() > 3 {
        format!(" (+{} more)", perm_denied.len() - 3)
    } else {
        String::new()
    };
    format!("Permission denied removing {}{suffix}", shown.join(", "))
}

fn combine_remove_error(
    perm_denied: &[PathBuf],
    other_err: Option<String>,
    paths: &SystemPaths,
) -> Option<String> {
    let mut parts = Vec::new();
    if let Some(m) = other_err {
        parts.push(m);
    }
    if !perm_denied.is_empty() {
        parts.push(format_perm_denied_msg(perm_denied, paths));
    }
    (!parts.is_empty()).then(|| parts.join("; "))
}

fn remove_targets_step(
    tx: &mpsc::Sender<ActionMessage>,
    cancel: &AtomicBool,
    title: &str,
    targets: &[PathBuf],
    paths: &SystemPaths,
    guard: &SafetyGuard,
) -> RemoveTargetsResult {
    let mut removed = Vec::new();
    let mut perm_denied = Vec::new();
    let mut errors = Vec::new();
    let total = targets.len();
    for (idx, p) in targets.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            errors.push("Operation cancelled by user.".to_string());
            break;
        }
        let _ = tx.send(ActionMessage::Progress {
            title: title.to_string(),
            detail: format!("Removing {}", paths.display_path(p)),
            done: idx,
            total,
        });
        match guard.safe_remove(p) {
            Ok(()) => removed.push(p.clone()),
            Err(SmflError::Io(ref err)) if err.kind() == std::io::ErrorKind::PermissionDenied => {
                perm_denied.push(p.clone());
            }
            Err(err) => errors.push(format!("Failed removing {}: {err}", paths.display_path(p))),
        }
    }
    let error = (!errors.is_empty()).then(|| errors.join("; "));
    RemoveTargetsResult {
        removed,
        perm_denied,
        error,
    }
}

fn execute_trash_targets_step(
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

fn execute_trash_restore_step(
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

fn execute_trash_delete_step(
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

fn execute_empty_trash_step(
    paths: &SystemPaths,
    guard: &SafetyGuard,
) -> (usize, u64, Option<String>) {
    match trash::empty_trash(paths, guard) {
        Ok((cnt, bytes)) => (cnt, bytes, None),
        Err(err) => (0, 0, Some(format!("Failed emptying Trash: {err}"))),
    }
}

fn execute_restore_backup_step(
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

fn execute_delete_backups_step(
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

fn execute_restore_and_prune_archive_step(
    archive_path: &std::path::Path,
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

pub(super) fn start_restore_backup_action(
    state: &mut TuiState,
    summary: backup::BackupSummary,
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
                execute_restore_and_prune_archive_step(&summary.archive_path, &paths_c, &guard_c);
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

pub(super) fn start_delete_backups_action(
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

fn execute_health_files_and_mimeapps_step(
    tx: &mpsc::Sender<ActionMessage>,
    cancel: &AtomicBool,
    entries: &[HealthEntry],
    do_backup: bool,
    paths: &SystemPaths,
    guard: &SafetyGuard,
) -> (Vec<String>, Vec<PathBuf>, String, Option<String>) {
    let mut fs_entries: Vec<(&HealthEntry, PathBuf)> = Vec::new();
    let mut mime_entries: Vec<(&HealthEntry, usize)> = Vec::new();
    for entry in entries {
        match &entry.kind {
            HealthKind::BrokenDesktop
            | HealthKind::BrokenSystemd
            | HealthKind::DeadSymlink
            | HealthKind::OrphanResidual => {
                if let Some(ref p) = entry.path {
                    fs_entries.push((entry, p.clone()));
                }
            }
            HealthKind::BrokenMimeapp { line_number } => {
                mime_entries.push((entry, *line_number));
            }
            HealthKind::ManagerOrphan { .. } => {}
        }
    }

    let fs_targets: Vec<PathBuf> = fs_entries.iter().map(|(_, p)| p.clone()).collect();
    for p in &fs_targets {
        if let Err(err) = guard.check_deletable(p) {
            return (Vec::new(), Vec::new(), String::new(), Some(err.to_string()));
        }
    }
    let mime_path = paths.config_dir.join("mimeapps.list");
    if !mime_entries.is_empty()
        && let Err(err) = guard.check_restorable(&mime_path)
    {
        return (Vec::new(), Vec::new(), String::new(), Some(err.to_string()));
    }

    let mut backup_note = String::new();
    if do_backup && (!fs_targets.is_empty() || !mime_entries.is_empty()) {
        let mut backup_targets = fs_targets.clone();
        if !mime_entries.is_empty() && mime_path.exists() && !backup_targets.contains(&mime_path) {
            backup_targets.push(mime_path.clone());
        }
        if !backup_targets.is_empty() {
            let _ = tx.send(ActionMessage::Progress {
                title: "Health Cleanup".into(),
                detail: "Creating .tar.gz rollback backup...".into(),
                done: 0,
                total: backup_targets.len(),
            });
            match run_backup_step("health-cleanup", &backup_targets, paths) {
                Ok(note) => backup_note = note,
                Err(err) => {
                    return (
                        Vec::new(),
                        Vec::new(),
                        String::new(),
                        Some(format!("Backup failed before health cleanup: {err}")),
                    );
                }
            }
        }
    }

    let step = remove_targets_step(tx, cancel, "Health Cleanup", &fs_targets, paths, guard);
    let removed_paths = step.removed;
    let err_opt = combine_remove_error(&step.perm_denied, step.error, paths);
    let mut completed_ids: Vec<String> = fs_entries
        .iter()
        .filter(|(_, p)| removed_paths.contains(p))
        .map(|(e, _)| e.id.clone())
        .collect();
    if let Some(msg) = err_opt {
        return (completed_ids, removed_paths, backup_note, Some(msg));
    }

    if !mime_entries.is_empty() {
        let _ = tx.send(ActionMessage::Progress {
            title: "Health Cleanup".into(),
            detail: "Updating mimeapps.list handlers...".into(),
            done: fs_targets.len(),
            total: fs_targets.len() + 1,
        });
        let mut keyed_entries: Vec<(String, Vec<String>)> = Vec::new();
        let mut fallback_lines: Vec<usize> = Vec::new();
        for (entry, line_num) in &mime_entries {
            let needle = format!(":{line_num} (");
            if let Some((_, rhs_wrapped)) = entry.label.split_once(&needle)
                && let Some(preview) = rhs_wrapped.strip_suffix(')')
                && let Some(parsed) =
                    crate::scanner::references::parse_mime_entry_from_preview(preview)
            {
                keyed_entries.push(parsed);
            } else {
                fallback_lines.push(*line_num);
            }
        }
        let keyed_res = if !keyed_entries.is_empty() {
            clean_broken_mimeapps_entries_for_paths(paths, &keyed_entries, guard)
        } else {
            Ok(0)
        };
        let fallback_res = if !fallback_lines.is_empty() {
            clean_broken_mimeapps_for_paths(paths, &fallback_lines, guard)
        } else {
            Ok(0)
        };
        match keyed_res.and_then(|a| fallback_res.map(|b| a + b)) {
            Ok(_) => {
                completed_ids.extend(mime_entries.iter().map(|(e, _)| e.id.clone()));
            }
            Err(err) => {
                return (
                    completed_ids,
                    removed_paths,
                    backup_note,
                    Some(format!("Failed updating mimeapps.list: {err}")),
                );
            }
        }
    }

    (completed_ids, removed_paths, backup_note, None)
}

#[allow(clippy::too_many_arguments)]
fn prune_completed_health_items(state: &mut TuiState, completed_ids: &[String]) {
    if !completed_ids.is_empty() {
        state
            .health_items
            .retain(|h| !completed_ids.contains(&h.id));
        state.marked_health.retain(|id| !completed_ids.contains(id));
        state.clamp_cursor();
    }
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
fn execute_health_clean_outcome(
    tx: &mpsc::Sender<ActionMessage>,
    cancel: &AtomicBool,
    completed_ids: Vec<String>,
    pkg_reclaimed: u64,
    entries: &[HealthEntry],
    do_backup: bool,
    paths: &SystemPaths,
    guard: &SafetyGuard,
) -> ActionOutcome {
    execute_health_clean_outcome_with_errors(
        tx,
        cancel,
        completed_ids,
        pkg_reclaimed,
        Vec::new(),
        entries,
        do_backup,
        SizeMode::DiskUsage,
        paths,
        guard,
    )
}

#[allow(clippy::too_many_arguments)]
fn execute_health_clean_outcome_with_errors(
    tx: &mpsc::Sender<ActionMessage>,
    cancel: &AtomicBool,
    mut completed_ids: Vec<String>,
    pkg_reclaimed: u64,
    mut pkg_errors: Vec<String>,
    entries: &[HealthEntry],
    do_backup: bool,
    size_mode: SizeMode,
    paths: &SystemPaths,
    guard: &SafetyGuard,
) -> ActionOutcome {
    let file_targets: Vec<PathBuf> = entries.iter().filter_map(|e| e.path.clone()).collect();
    let touched_mime = entries
        .iter()
        .any(|e| matches!(e.kind, HealthKind::BrokenMimeapp { .. }));
    let fs_reclaimed = measure_paths_unique(&file_targets, size_mode);
    let (file_ids, deleted_paths, backup_note, err_opt) =
        execute_health_files_and_mimeapps_step(tx, cancel, entries, do_backup, paths, guard);
    completed_ids.extend(file_ids);
    if let Some(err) = err_opt {
        pkg_errors.push(err);
    }
    let updated_mimeapps = if touched_mime {
        Some(crate::scanner::scan_broken_mimeapps_for_paths(paths))
    } else {
        None
    };
    let error = if pkg_errors.is_empty() {
        None
    } else {
        Some(("Health Cleanup Error".into(), pkg_errors.join("; ")))
    };
    ActionOutcome::HealthCleanDone {
        completed_ids,
        deleted_paths,
        reclaimed: pkg_reclaimed.saturating_add(fs_reclaimed),
        backup_note,
        updated_mimeapps,
        error,
    }
}

pub(super) fn collect_purge_preflight(
    apps: &[AppFootprint],
    app_names: &[String],
    paths: &SystemPaths,
) -> (Vec<RunningProcess>, Vec<String>, Vec<String>) {
    let runner = RealCommandRunner::from_paths(paths);
    let mut terms_set = std::collections::BTreeSet::new();
    let mut pacman_ids = Vec::new();
    for app in apps.iter().filter(|a| app_names.contains(&a.name)) {
        let q = ScanQuery::from_packages(&app.name, &app.packages);
        for t in q.terms {
            terms_set.insert(t);
        }
        for p in &app.packages {
            if p.manager == "pacman" && !pacman_ids.contains(&p.canonical_id) {
                pacman_ids.push(p.canonical_id.clone());
            }
        }
    }
    if terms_set.is_empty() {
        for n in app_names {
            terms_set.insert(n.clone());
        }
    }
    let terms: Vec<String> = terms_set.into_iter().collect();
    let procs = find_running_processes(&terms, &runner);
    let mut required_by = Vec::new();
    let mut removal_preview = Vec::new();
    for pac_id in &pacman_ids {
        for req in pacman::query_required_by(pac_id, &runner) {
            if !required_by.contains(&req) {
                required_by.push(req);
            }
        }
        for item in pacman::preview_remove(pac_id, &runner) {
            if !removal_preview.contains(&item) {
                removal_preview.push(item);
            }
        }
    }
    (procs, required_by, removal_preview)
}

pub(super) fn start_health_clean_action(
    term: &mut TerminalGuard,
    state: &mut TuiState,
    entries: Vec<HealthEntry>,
    do_backup: bool,
    paths: &SystemPaths,
    guard: &SafetyGuard,
    action_cancel: &mut Arc<AtomicBool>,
    action_rx: &mut Option<Receiver<ActionMessage>>,
) -> Result<()> {
    let mut completed_ids = Vec::new();
    let mut pkg_errors = Vec::new();
    let mut pkg_reclaimed = 0u64;
    let runner = RealCommandRunner::from_paths(paths);
    let managers = all_managers();

    for entry in &entries {
        if let HealthKind::ManagerOrphan { manager, package } = &entry.kind {
            let Some(mgr) = managers.iter().find(|m| m.name() == manager) else {
                pkg_errors.push(format!("[{manager}] {package}: unknown package manager"));
                continue;
            };
            let Some(pkg) = mgr.find_package(package, &runner, paths) else {
                pkg_errors.push(format!("[{manager}] {package}: package not found"));
                continue;
            };
            let notice = (!pkg.uninstall_cmd.is_empty()).then(|| pkg.uninstall_cmd.join(" "));
            let res = run_suspended(term, notice.as_deref(), || {
                uninstall_via_manager(&pkg, &runner, guard, false)
            });
            match res {
                Ok(_) => {
                    pkg_reclaimed = pkg_reclaimed.saturating_add(pkg.installed_size_bytes);
                    completed_ids.push(entry.id.clone());
                    state.mark_package_uninstalled_by_id(manager, package);
                }
                Err(err) => {
                    pkg_errors.push(format!("[{manager}] {package}: {err}"));
                }
            }
        }
    }
    prune_completed_health_items(state, &completed_ids);

    let size_mode = state.size_mode;
    let paths_c = paths.clone();
    let guard_c = guard.clone();
    let total = entries.len().max(1);
    spawn_action_worker(
        state,
        "Health Cleanup",
        "Cleaning selected health items...",
        total,
        action_cancel,
        action_rx,
        move |tx, cancel| {
            let outcome = execute_health_clean_outcome_with_errors(
                &tx,
                &cancel,
                completed_ids,
                pkg_reclaimed,
                pkg_errors,
                &entries,
                do_backup,
                size_mode,
                &paths_c,
                &guard_c,
            );
            let _ = tx.send(done_msg(outcome));
        },
    );
    Ok(())
}

pub(super) fn start_trash_action(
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

pub(super) fn start_trash_restore_action(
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

pub(super) fn start_trash_delete_action(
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

pub(super) fn start_empty_trash_action(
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

#[allow(clippy::too_many_arguments)]
pub(super) fn start_delete_action(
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

fn collect_purge_paths(app: &AppFootprint, purge_native: bool) -> Vec<PathBuf> {
    let has_non_standalone = app.packages.iter().any(|p| p.manager != "standalone");
    let include_standalone = purge_native || !has_non_standalone;

    let mut all_paths: Vec<PathBuf> = Vec::new();
    for art in &app.artifacts {
        if !include_standalone {
            let is_standalone_art = app
                .packages
                .iter()
                .filter(|p| p.manager == "standalone")
                .any(|p| p.standalone_paths.contains(&art.path));
            if is_standalone_art {
                continue;
            }
        }
        if !all_paths.contains(&art.path) {
            all_paths.push(art.path.clone());
        }
    }
    if include_standalone {
        for pkg in &app.packages {
            for sp in &pkg.standalone_paths {
                if !all_paths.contains(sp) {
                    all_paths.push(sp.clone());
                }
            }
        }
    }
    all_paths
}

fn stop_app_processes_after_backup(
    stop_procs: &[RunningProcess],
    apps: &[AppFootprint],
    runner: &dyn crate::pkgmanager::CommandRunner,
) -> Result<()> {
    if stop_procs.is_empty() {
        return Ok(());
    }
    let mut terms_set = std::collections::BTreeSet::new();
    for app in apps {
        for t in ScanQuery::from_packages(&app.name, &app.packages).terms {
            terms_set.insert(t);
        }
    }
    let terms: Vec<String> = terms_set.into_iter().collect();
    let stopped = stop_processes(stop_procs, &terms, runner)?;
    if !stopped.is_empty() {
        std::thread::sleep(Duration::from_millis(150));
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(super) fn start_purge_app_action(
    term: &mut TerminalGuard,
    state: &mut TuiState,
    app: AppFootprint,
    do_backup: bool,
    purge_native: bool,
    stop_procs: Vec<RunningProcess>,
    references: Vec<ConfigReference>,
    clean_mimeapps: bool,
    paths: &SystemPaths,
    guard: &SafetyGuard,
    action_cancel: &mut Arc<AtomicBool>,
    action_rx: &mut Option<Receiver<ActionMessage>>,
) -> Result<()> {
    let all_paths = collect_purge_paths(&app, purge_native);
    if !validate_targets_deletable(state, &all_paths, guard) {
        return Ok(());
    }

    let size_mode = state.size_mode;
    if do_backup && !all_paths.is_empty() {
        let paths_c = paths.clone();
        let app_name = app.name.clone();
        spawn_action_worker(
            state,
            "Backing Up Before Purge",
            &format!("Creating .tar.gz rollback backup for '{app_name}'..."),
            all_paths.len(),
            action_cancel,
            action_rx,
            move |tx, cancel| {
                let reclaimed = measure_paths_unique(&all_paths, size_mode);
                if cancel.load(Ordering::Relaxed) {
                    let _ = tx.send(done_msg(ActionOutcome::PurgeBackupReady {
                        app,
                        all_paths,
                        reclaimed: 0,
                        backup_note: String::new(),
                        purge_native,
                        stop_procs,
                        references,
                        clean_mimeapps,
                        error: Some(("Cancelled".into(), "Purge cancelled before start.".into())),
                    }));
                    return;
                }
                match run_backup_step(&app.name, &all_paths, &paths_c) {
                    Ok(backup_note) => {
                        let error = if cancel.load(Ordering::Relaxed) {
                            Some(("Cancelled".into(), "Purge cancelled by user.".into()))
                        } else {
                            None
                        };
                        let _ = tx.send(done_msg(ActionOutcome::PurgeBackupReady {
                            app,
                            all_paths,
                            reclaimed,
                            backup_note,
                            purge_native,
                            stop_procs,
                            references,
                            clean_mimeapps,
                            error,
                        }));
                    }
                    Err(err) => {
                        let _ = tx.send(done_msg(ActionOutcome::PurgeBackupReady {
                            app,
                            all_paths,
                            reclaimed: 0,
                            backup_note: String::new(),
                            purge_native,
                            stop_procs,
                            references,
                            clean_mimeapps,
                            error: Some((
                                "Backup Failed".into(),
                                format!("Aborted purge because backup failed: {err}"),
                            )),
                        }));
                    }
                }
            },
        );
        return Ok(());
    }

    let reclaimed = measure_paths_unique(&all_paths, size_mode);
    continue_purge_after_backup(
        term,
        state,
        app,
        all_paths,
        reclaimed,
        String::new(),
        purge_native,
        stop_procs,
        references,
        clean_mimeapps,
        paths,
        guard,
        action_cancel,
        action_rx,
    )
}

fn retain_non_failed_manager_paths(
    paths_vec: &mut Vec<PathBuf>,
    failed_managers: &std::collections::BTreeSet<(&'static str, String)>,
    sys_paths: &SystemPaths,
) {
    if failed_managers.is_empty() {
        return;
    }
    let flatpak_dir = sys_paths.home.join(".var/app");
    let snap_dir = sys_paths.home.join("snap");
    paths_vec.retain(|p| {
        !failed_managers.iter().any(|(mgr, cid)| match *mgr {
            "flatpak" => p.starts_with(flatpak_dir.join(cid)),
            "snap" => p.starts_with(snap_dir.join(cid)),
            _ => false,
        })
    });
}

#[allow(clippy::too_many_arguments)]
fn continue_purge_after_backup(
    term: &mut TerminalGuard,
    state: &mut TuiState,
    app: AppFootprint,
    mut all_paths: Vec<PathBuf>,
    reclaimed: u64,
    backup_note: String,
    purge_native: bool,
    stop_procs: Vec<RunningProcess>,
    references: Vec<ConfigReference>,
    clean_mimeapps: bool,
    paths: &SystemPaths,
    guard: &SafetyGuard,
    action_cancel: &mut Arc<AtomicBool>,
    action_rx: &mut Option<Receiver<ActionMessage>>,
) -> Result<()> {
    let runner = RealCommandRunner::from_paths(paths);
    stop_app_processes_after_backup(&stop_procs, std::slice::from_ref(&app), &runner)?;

    let mut uninstalled_pkg_bytes = 0u64;
    let mut pkg_errors = Vec::new();
    let mut failed_managers = std::collections::BTreeSet::new();
    let mut has_native = false;
    let mut succeeded_native = 0usize;

    if purge_native {
        for pkg in &app.packages {
            if pkg.manager == "standalone" {
                continue;
            }
            has_native = true;
            let notice = (!pkg.uninstall_cmd.is_empty()).then(|| pkg.uninstall_cmd.join(" "));
            let res = run_suspended(term, notice.as_deref(), || {
                uninstall_via_manager(pkg, &runner, guard, false)
            });
            match res {
                Ok(_) => {
                    succeeded_native += 1;
                    uninstalled_pkg_bytes =
                        uninstalled_pkg_bytes.saturating_add(pkg.installed_size_bytes);
                    state.mark_package_uninstalled(&app.name, pkg.manager, &pkg.canonical_id);
                }
                Err(err) => {
                    failed_managers.insert((pkg.manager, pkg.canonical_id.clone()));
                    pkg_errors.push(format!("[{}] {}: {err}", pkg.manager, pkg.canonical_id));
                }
            }
        }
    }

    let partial_pkg_failure = !pkg_errors.is_empty();
    let has_standalone = app.packages.iter().any(|p| p.manager == "standalone");
    if has_native && partial_pkg_failure && succeeded_native == 0 && !has_standalone {
        state.popup = Popup::Notice {
            title: "Package Removal Failed".into(),
            message: pkg_errors.join("; "),
            is_error: true,
        };
        return Ok(());
    }

    if partial_pkg_failure {
        retain_non_failed_manager_paths(&mut all_paths, &failed_managers, paths);
    }
    let failed_list: Vec<(&'static str, String)> = failed_managers.into_iter().collect();

    let paths_c = paths.clone();
    let guard_c = guard.clone();
    let total = all_paths.len();
    let app_name = app.name.clone();
    let size_mode = state.size_mode;
    spawn_action_worker(
        state,
        "Purging Residuals",
        &format!("Removing '{app_name}' files..."),
        total,
        action_cancel,
        action_rx,
        move |tx, cancel| {
            let step = remove_targets_step(
                &tx,
                &cancel,
                "Purging Residuals",
                &all_paths,
                &paths_c,
                &guard_c,
            );
            let reclaimed_actual = if step.perm_denied.is_empty() {
                reclaimed
            } else {
                reclaimed.saturating_sub(measure_paths_unique(&step.perm_denied, size_mode))
            };
            let mut errs = pkg_errors;
            if let Some(m) = step.error {
                errs.push(m);
            }
            let combined_err = if errs.is_empty() {
                None
            } else {
                let title = if partial_pkg_failure {
                    "Partial Purge Failure"
                } else {
                    "Purge Error"
                };
                Some((title.into(), errs.join("; ")))
            };
            let _ = tx.send(done_msg(ActionOutcome::PurgeRemoveDone {
                app,
                removed: step.removed,
                perm_denied: step.perm_denied,
                reclaimed: reclaimed_actual,
                uninstalled_pkg_bytes,
                backup_note,
                purge_native,
                partial_pkg_failure,
                failed_managers: failed_list,
                references,
                clean_mimeapps,
                error: combined_err,
            }));
        },
    );
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(super) fn start_batch_purge_action(
    term: &mut TerminalGuard,
    state: &mut TuiState,
    apps: Vec<AppFootprint>,
    do_backup: bool,
    purge_native: bool,
    stop_procs: Vec<RunningProcess>,
    references: Vec<ConfigReference>,
    clean_mimeapps: bool,
    paths: &SystemPaths,
    guard: &SafetyGuard,
    action_cancel: &mut Arc<AtomicBool>,
    action_rx: &mut Option<Receiver<ActionMessage>>,
) -> Result<()> {
    let mut app_paths = Vec::with_capacity(apps.len());
    for app in &apps {
        let p = collect_purge_paths(app, purge_native);
        if !validate_targets_deletable(state, &p, guard) {
            return Ok(());
        }
        app_paths.push(p);
    }
    let size_mode = state.size_mode;
    if do_backup && app_paths.iter().any(|p| !p.is_empty()) {
        let paths_c = paths.clone();
        let total = apps.len();
        spawn_action_worker(
            state,
            "Backing Up Batch Purge",
            "Creating .tar.gz backups...",
            total,
            action_cancel,
            action_rx,
            move |tx, cancel| {
                let flat: Vec<PathBuf> = app_paths.iter().flatten().cloned().collect();
                let reclaimed = measure_paths_unique(&flat, size_mode);
                let mut backup_notes = Vec::with_capacity(apps.len());
                for (idx, (app, targets)) in apps.iter().zip(&app_paths).enumerate() {
                    if cancel.load(Ordering::Relaxed) {
                        let _ = tx.send(done_msg(ActionOutcome::BatchBackupReady {
                            apps,
                            app_paths,
                            reclaimed: 0,
                            backup_notes,
                            purge_native,
                            stop_procs,
                            references,
                            clean_mimeapps,
                            error: Some(("Cancelled".into(), "Batch purge cancelled.".into())),
                        }));
                        return;
                    }
                    if targets.is_empty() {
                        backup_notes.push(String::new());
                        continue;
                    }
                    let _ = tx.send(ActionMessage::Progress {
                        title: "Backing Up Batch Purge".into(),
                        detail: format!("Backing up {}...", app.name),
                        done: idx,
                        total,
                    });
                    match run_backup_step(&app.name, targets, &paths_c) {
                        Ok(note) => backup_notes.push(note),
                        Err(err) => {
                            let err_msg = format!("Aborted batch purge ({}): {err}", app.name);
                            let _ = tx.send(done_msg(ActionOutcome::BatchBackupReady {
                                apps,
                                app_paths,
                                reclaimed: 0,
                                backup_notes,
                                purge_native,
                                stop_procs,
                                references,
                                clean_mimeapps,
                                error: Some(("Backup Failed".into(), err_msg)),
                            }));
                            return;
                        }
                    }
                }
                let _ = tx.send(done_msg(ActionOutcome::BatchBackupReady {
                    apps,
                    app_paths,
                    reclaimed,
                    backup_notes,
                    purge_native,
                    stop_procs,
                    references,
                    clean_mimeapps,
                    error: None,
                }));
            },
        );
        return Ok(());
    }

    let flat: Vec<PathBuf> = app_paths.iter().flatten().cloned().collect();
    let reclaimed = measure_paths_unique(&flat, size_mode);
    let backup_notes = vec![String::new(); apps.len()];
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
    )
}

#[allow(clippy::too_many_arguments)]
fn continue_batch_after_backup(
    term: &mut TerminalGuard,
    state: &mut TuiState,
    apps: Vec<AppFootprint>,
    mut app_paths: Vec<Vec<PathBuf>>,
    reclaimed: u64,
    backup_notes: Vec<String>,
    purge_native: bool,
    stop_procs: Vec<RunningProcess>,
    references: Vec<ConfigReference>,
    clean_mimeapps: bool,
    paths: &SystemPaths,
    guard: &SafetyGuard,
    action_cancel: &mut Arc<AtomicBool>,
    action_rx: &mut Option<Receiver<ActionMessage>>,
) -> Result<()> {
    let runner = RealCommandRunner::from_paths(paths);
    stop_app_processes_after_backup(&stop_procs, &apps, &runner)?;

    let mut uninstalled_bytes = 0u64;
    let mut pkg_errors = Vec::new();
    let mut app_pkg_failed = vec![false; apps.len()];

    if purge_native {
        for (idx, app) in apps.iter().enumerate() {
            let mut app_had_native = false;
            let mut app_succeeded_native = 0usize;
            let mut app_failed_mgrs = std::collections::BTreeSet::new();
            for pkg in &app.packages {
                if pkg.manager == "standalone" {
                    continue;
                }
                app_had_native = true;
                let notice = (!pkg.uninstall_cmd.is_empty()).then(|| pkg.uninstall_cmd.join(" "));
                let res = run_suspended(term, notice.as_deref(), || {
                    uninstall_via_manager(pkg, &runner, guard, false)
                });
                match res {
                    Ok(_) => {
                        app_succeeded_native += 1;
                        uninstalled_bytes =
                            uninstalled_bytes.saturating_add(pkg.installed_size_bytes);
                        state.mark_package_uninstalled(&app.name, pkg.manager, &pkg.canonical_id);
                    }
                    Err(err) => {
                        app_pkg_failed[idx] = true;
                        app_failed_mgrs.insert((pkg.manager, pkg.canonical_id.clone()));
                        pkg_errors.push(format!("{}: [{}] {err}", app.name, pkg.manager));
                    }
                }
            }
            if app_had_native && app_pkg_failed[idx] && app_succeeded_native == 0 {
                app_paths[idx].clear();
            } else if !app_failed_mgrs.is_empty() {
                retain_non_failed_manager_paths(&mut app_paths[idx], &app_failed_mgrs, paths);
            }
        }
    }

    let paths_c = paths.clone();
    let guard_c = guard.clone();
    let backup_count = backup_notes.iter().filter(|s| !s.is_empty()).count();
    let total_apps = apps.len();
    let size_mode = state.size_mode;
    spawn_action_worker(
        state,
        "Purging Selected Apps",
        "Removing residual paths...",
        total_apps,
        action_cancel,
        action_rx,
        move |tx, cancel| {
            let mut purged_apps = Vec::with_capacity(apps.len());
            let mut succeeded_apps = Vec::new();
            let mut removed_all = Vec::new();
            let mut perm_denied_all = Vec::new();
            let mut file_errors = pkg_errors;
            for ((app, targets), pkg_failed) in apps.into_iter().zip(app_paths).zip(app_pkg_failed)
            {
                if cancel.load(Ordering::Relaxed) {
                    let _ = tx.send(done_msg(ActionOutcome::BatchRemoveDone {
                        purged_apps,
                        removed_all,
                        perm_denied: perm_denied_all,
                        reclaimed: reclaimed.saturating_add(uninstalled_bytes),
                        backup_count,
                        succeeded_apps,
                        references,
                        clean_mimeapps,
                        error: Some(("Cancelled".into(), "Batch purge cancelled.".into())),
                    }));
                    return;
                }
                if pkg_failed && targets.is_empty() {
                    purged_apps.push((app.name, Vec::new(), false));
                    continue;
                }
                let step = remove_targets_step(
                    &tx,
                    &cancel,
                    &format!("Purging {}", app.name),
                    &targets,
                    &paths_c,
                    &guard_c,
                );
                removed_all.extend(step.removed.iter().cloned());
                let app_perm_denied = !step.perm_denied.is_empty();
                perm_denied_all.extend(step.perm_denied);
                let full_purge = (purge_native
                    || !app.packages.iter().any(|p| p.manager != "standalone"))
                    && !pkg_failed
                    && !app_perm_denied;
                let had_err = step.error.is_some();
                purged_apps.push((app.name.clone(), step.removed, full_purge && !had_err));
                if !had_err && !pkg_failed && !app_perm_denied {
                    succeeded_apps.push(app);
                }
                if let Some(msg) = step.error {
                    file_errors.push(msg);
                }
            }
            let reclaimed_actual = if perm_denied_all.is_empty() {
                reclaimed
            } else {
                reclaimed.saturating_sub(measure_paths_unique(&perm_denied_all, size_mode))
            };
            let combined_err = if file_errors.is_empty() {
                None
            } else {
                Some(("Batch Purge Error".into(), file_errors.join("; ")))
            };
            let _ = tx.send(done_msg(ActionOutcome::BatchRemoveDone {
                purged_apps,
                removed_all,
                perm_denied: perm_denied_all,
                reclaimed: reclaimed_actual.saturating_add(uninstalled_bytes),
                backup_count,
                succeeded_apps,
                references,
                clean_mimeapps,
                error: combined_err,
            }));
        },
    );
    Ok(())
}

fn restored_overlaps_scan_root(state: &TuiState, restored: &[PathBuf]) -> bool {
    !restored.is_empty()
        && restored
            .iter()
            .any(|p| p.starts_with(&state.scan_root) || state.scan_root.starts_with(p))
}

fn apply_mime_cleanup_for_apps(
    apps: &[&AppFootprint],
    mut remaining_refs: Vec<ConfigReference>,
    clean_mimeapps: bool,
    show_remaining_popup: bool,
    paths: &SystemPaths,
    guard: &SafetyGuard,
    state: &mut TuiState,
) -> Option<String> {
    if clean_mimeapps {
        let mimeapps_path = paths.config_dir.join("mimeapps.list");
        let mut total_cleaned = 0usize;
        for app in apps {
            let scan_query = ScanQuery::from_packages(&app.name, &app.packages);
            match clean_mimeapps_references(&mimeapps_path, &scan_query, guard) {
                Ok(cnt) => total_cleaned += cnt,
                Err(err) => return Some(err.to_string()),
            }
        }
        if total_cleaned > 0 {
            remaining_refs.retain(|r| !r.is_mimeapps);
            state
                .status_msg
                .push_str(&format!(" ({total_cleaned} mimeapps cleaned)"));
        }
    }
    if show_remaining_popup && !remaining_refs.is_empty() {
        let mut lines: Vec<String> = remaining_refs
            .iter()
            .take(6)
            .map(|r| {
                format!(
                    "{}:{} -> {}",
                    paths.display_path(&r.path),
                    r.line_number,
                    r.line_preview
                )
            })
            .collect();
        if remaining_refs.len() > 6 {
            lines.push(format!("... and {} more", remaining_refs.len() - 6));
        }
        state.popup = Popup::Notice {
            title: "Purge Complete: Remaining Config Refs".into(),
            message: lines.join("\n"),
            is_error: false,
        };
    }
    None
}

pub(super) fn run_sudo_remove_action(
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

fn apply_restore_done_outcome(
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
    } else {
        state.status_msg = format!(
            "Restored {} path(s) from '{target}' and removed archive",
            restored.len()
        );
    }
    overlaps
}

fn apply_backups_list_update(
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

fn finish_with_perm_denied(
    state: &mut TuiState,
    perm_denied: Vec<PathBuf>,
    error: Option<(String, String)>,
    err_title: &str,
    paths: &SystemPaths,
) -> bool {
    if let Some((title, msg)) = error {
        let full_msg = if perm_denied.is_empty() {
            msg
        } else {
            format!("{msg}; {}", format_perm_denied_msg(&perm_denied, paths))
        };
        state.popup = Popup::Notice {
            title,
            message: full_msg,
            is_error: true,
        };
        return true;
    }
    if can_offer_sudo_remove(&perm_denied, paths) {
        state.status_msg = format!(
            "{} root-owned path(s) require sudo (No skips them safely)",
            perm_denied.len()
        );
        state.popup = Popup::ConfirmSudoRemove {
            targets: perm_denied,
            confirm_yes: false,
            scroll: 0,
        };
        return true;
    }
    if !perm_denied.is_empty() {
        state.popup = Popup::Notice {
            title: err_title.into(),
            message: format_perm_denied_msg(&perm_denied, paths),
            is_error: true,
        };
        return true;
    }
    false
}

pub(super) fn handle_action_outcome(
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
        } => {
            let has_non_standalone = app.packages.iter().any(|p| p.manager != "standalone");
            if error.is_some() || !perm_denied.is_empty() {
                state.remove_deleted_paths(&removed);
                if (partial_pkg_failure || error.is_none()) && clean_mimeapps {
                    let mut cleaned_app = app.clone();
                    cleaned_app.packages.retain(|p| {
                        !failed_managers
                            .iter()
                            .any(|(m, c)| *m == p.manager && *c == p.canonical_id)
                    });
                    if !cleaned_app.packages.is_empty() || error.is_none() {
                        let _ = apply_mime_cleanup_for_apps(
                            &[&cleaned_app],
                            references,
                            clean_mimeapps,
                            false,
                            paths,
                            guard,
                            state,
                        );
                    }
                }
                finish_with_perm_denied(state, perm_denied, error, "Purge Error", paths);
                return Ok(needs_fs_rescan);
            }
            if purge_native || !has_non_standalone {
                let total_reclaimed = reclaimed.saturating_add(uninstalled_pkg_bytes);
                state.remove_purged_app(&app.name, &removed);
                state.status_msg = format!(
                    "Purged '{}', reclaimed {}{}",
                    app.name,
                    format_bytes(total_reclaimed),
                    backup_note
                );
            } else {
                state.remove_deleted_paths(&removed);
                state.status_msg = format!(
                    "Cleaned '{}' residuals, reclaimed {} (package kept){}",
                    app.name,
                    format_bytes(reclaimed),
                    backup_note
                );
            }
            if let Some(mime_err) = apply_mime_cleanup_for_apps(
                &[&app],
                references,
                clean_mimeapps,
                true,
                paths,
                guard,
                state,
            ) {
                state.popup = Popup::Notice {
                    title: "Mimeapps Cleanup Error".into(),
                    message: mime_err,
                    is_error: true,
                };
                return Ok(needs_fs_rescan);
            }
        }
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
        } => {
            let count = purged_apps.len();
            for (app_name, deleted, full_purge) in purged_apps {
                if full_purge {
                    state.remove_purged_app(&app_name, &deleted);
                } else {
                    state.remove_deleted_paths(&deleted);
                }
            }
            state.remove_deleted_paths(&removed_all);
            state.marked_apps.clear();
            let succeeded_refs: Vec<&AppFootprint> = succeeded_apps.iter().collect();
            if error.is_some() || !perm_denied.is_empty() {
                if clean_mimeapps && !succeeded_refs.is_empty() {
                    let _ = apply_mime_cleanup_for_apps(
                        &succeeded_refs,
                        references,
                        clean_mimeapps,
                        false,
                        paths,
                        guard,
                        state,
                    );
                }
                finish_with_perm_denied(state, perm_denied, error, "Batch Purge Error", paths);
            } else {
                let b_note = if backup_count > 0 {
                    format!(" ({backup_count} backup(s))")
                } else {
                    String::new()
                };
                state.status_msg = format!(
                    "Processed {count} app(s), reclaimed {}{}",
                    format_bytes(reclaimed),
                    b_note
                );
                if let Some(mime_err) = apply_mime_cleanup_for_apps(
                    &succeeded_refs,
                    references,
                    clean_mimeapps,
                    true,
                    paths,
                    guard,
                    state,
                ) {
                    state.popup = Popup::Notice {
                        title: "Mimeapps Cleanup Error".into(),
                        message: mime_err,
                        is_error: true,
                    };
                }
            }
        }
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
            if let Some(list) = trash_list {
                state.trash_items = list;
                state.trash_loaded = true;
                let ids: HashSet<String> = state.trash_items.iter().map(|i| i.id.clone()).collect();
                state.marked_trash.retain(|id| ids.contains(id));
                state.clamp_cursor();
            }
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
            if let Some(list) = trash_list {
                state.trash_items = list;
                state.trash_loaded = true;
                let ids: HashSet<String> = state.trash_items.iter().map(|i| i.id.clone()).collect();
                state.marked_trash.retain(|id| ids.contains(id));
                state.clamp_cursor();
            }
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

#[cfg(test)]
mod tests {
    use super::super::{initial_fs_scan_root, should_break_drain, should_process_key};
    use super::*;
    use crate::config::Config;
    use crate::ui::tui::model::ViewTab;
    use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
    use tempfile::TempDir;

    #[test]
    fn key_filter_accepts_press_and_repeat_and_skips_release_without_redraw() {
        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let guard = SafetyGuard::new(&paths, &Config::default());
        let mut st = TuiState::new(paths.home.clone(), ViewTab::Apps, true, paths);
        st.apps_scanning = false;

        let mut release = KeyEvent::new(KeyCode::Down, KeyModifiers::NONE);
        release.kind = KeyEventKind::Release;
        assert!(!should_process_key(release.kind));

        let mut repeat = KeyEvent::new(KeyCode::Down, KeyModifiers::NONE);
        repeat.kind = KeyEventKind::Repeat;
        assert!(should_process_key(repeat.kind));

        let mut press = KeyEvent::new(KeyCode::Char('?'), KeyModifiers::NONE);
        press.kind = KeyEventKind::Press;
        assert!(should_process_key(press.kind));

        // Opening a popup must stop draining further queued keys so stale repeats cannot confirm it
        let had_popup = !matches!(st.popup, Popup::None);
        let eff = st.handle_key(press, &guard);
        assert!(should_break_drain(&eff, had_popup, &st));
    }

    #[test]
    fn collect_purge_paths_preserves_standalone_when_keeping_native_packages() {
        use crate::pkgmanager::InstalledPackage;
        use crate::scanner::{Artifact, ArtifactCategory};
        use crate::ui::tui::scanner_bg::AppFootprint;

        let bin = PathBuf::from("/home/u/.local/bin/mytool");
        let opt_dir = PathBuf::from("/opt/mytool");
        let cfg = PathBuf::from("/home/u/.config/mytool");

        let mixed = AppFootprint {
            name: "mytool".into(),
            manager: "pacman,standalone".into(),
            is_orphan: false,
            packages: vec![
                InstalledPackage {
                    manager: "pacman",
                    canonical_id: "mytool".into(),
                    display_name: "mytool".into(),
                    extra_identifiers: vec![],
                    uninstall_cmd: vec![],
                    standalone_paths: vec![],
                    installed_size_bytes: 5_000,
                },
                InstalledPackage {
                    manager: "standalone",
                    canonical_id: "mytool".into(),
                    display_name: "mytool".into(),
                    extra_identifiers: vec![],
                    uninstall_cmd: vec![],
                    standalone_paths: vec![bin.clone(), opt_dir.clone()],
                    installed_size_bytes: 0,
                },
            ],
            artifacts: vec![
                Artifact {
                    category: ArtifactCategory::Binary,
                    path: bin.clone(),
                    size_bytes: 200,
                    reason: "bin".into(),
                },
                Artifact {
                    category: ArtifactCategory::System,
                    path: opt_dir.clone(),
                    size_bytes: 400,
                    reason: "opt".into(),
                },
                Artifact {
                    category: ArtifactCategory::Config,
                    path: cfg.clone(),
                    size_bytes: 100,
                    reason: "cfg".into(),
                },
            ],
            pkg_bytes: 5_000,
            residual_bytes: 700,
            total_bytes: 5_700,
        };

        assert_eq!(collect_purge_paths(&mixed, false), vec![cfg.clone()]);
        assert_eq!(
            collect_purge_paths(&mixed, true),
            vec![bin.clone(), opt_dir.clone(), cfg.clone()]
        );

        // Pure standalone apps always include standalone_paths even with purge_native = false
        let mut pure_standalone = mixed;
        pure_standalone.packages.remove(0);
        pure_standalone.manager = "standalone".into();
        assert_eq!(
            collect_purge_paths(&pure_standalone, false),
            vec![bin, opt_dir, cfg]
        );
    }

    #[test]
    fn initial_fs_scan_root_and_action_steps_handle_backup_remove_and_cancel() {
        use std::path::Path;
        assert_eq!(
            initial_fs_scan_root(Path::new("/home/alice/projects")),
            PathBuf::from("/")
        );
        assert_eq!(
            initial_fs_scan_root(Path::new("/mnt/usb/data")),
            PathBuf::from("/mnt/usb/data")
        );
        assert_eq!(
            initial_fs_scan_root(Path::new("/media/cdrom")),
            PathBuf::from("/media/cdrom")
        );
        assert_eq!(
            initial_fs_scan_root(Path::new("/run/media/alice/drive")),
            PathBuf::from("/run/media/alice/drive")
        );

        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let guard = SafetyGuard::new(&paths, &Config::default());
        let doomed_a = paths.cache_dir.join("temp-a");
        let doomed_b = paths.cache_dir.join("temp-b");
        std::fs::create_dir_all(&doomed_a).unwrap();
        std::fs::create_dir_all(&doomed_b).unwrap();
        std::fs::write(doomed_a.join("f.bin"), b"abc").unwrap();

        let backup_note = run_backup_step("temp", std::slice::from_ref(&doomed_a), &paths).unwrap();
        assert!(backup_note.contains("(backup:"));

        // Cancellation stops remove_targets_step before removing targets
        let (tx, rx) = mpsc::channel();
        let cancel_on = AtomicBool::new(true);
        let res_cancel = remove_targets_step(
            &tx,
            &cancel_on,
            "Delete",
            std::slice::from_ref(&doomed_b),
            &paths,
            &guard,
        );
        assert!(res_cancel.removed.is_empty());
        assert!(res_cancel.perm_denied.is_empty());
        assert_eq!(
            res_cancel.error.as_deref(),
            Some("Operation cancelled by user.")
        );
        assert!(doomed_b.exists());

        // Normal removal deletes all targets and emits ActionMessage::Progress
        let cancel_off = AtomicBool::new(false);
        let res_ok = remove_targets_step(
            &tx,
            &cancel_off,
            "Delete",
            &[doomed_a.clone(), doomed_b.clone()],
            &paths,
            &guard,
        );
        assert!(res_ok.error.is_none());
        assert!(res_ok.perm_denied.is_empty());
        assert_eq!(res_ok.removed, vec![doomed_a.clone(), doomed_b.clone()]);
        assert!(!doomed_a.exists() && !doomed_b.exists());
        assert!(
            rx.try_iter()
                .any(|m| matches!(m, ActionMessage::Progress { .. }))
        );
    }

    #[test]
    fn trash_action_steps_move_restore_delete_and_empty_safely() {
        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let guard = SafetyGuard::new(&paths, &Config::default());
        std::fs::create_dir_all(&paths.home).unwrap();

        let target_a = paths.home.join("doc-a.txt");
        let target_b = paths.home.join("doc-b.txt");
        std::fs::write(&target_a, b"alpha").unwrap();
        std::fs::write(&target_b, b"beta").unwrap();

        let (tx, _rx) = mpsc::channel();
        let cancel = AtomicBool::new(false);
        let (moved, err) = execute_trash_targets_step(
            &tx,
            &cancel,
            &[target_a.clone(), target_b.clone()],
            &paths,
            &guard,
        );
        assert!(err.is_none());
        assert_eq!(moved.len(), 2);
        assert!(!target_a.exists() && !target_b.exists());

        let trash_list = crate::trash::list_trash(&paths).unwrap();
        assert_eq!(trash_list.len(), 2);

        let item_a = trash_list
            .iter()
            .find(|i| i.original_path == target_a)
            .unwrap()
            .clone();
        let (restored, err_r) =
            execute_trash_restore_step(&tx, &cancel, std::slice::from_ref(&item_a), &paths, &guard);
        assert!(err_r.is_none());
        assert_eq!(restored, vec![target_a.clone()]);
        assert!(target_a.exists());

        // Move target_a again so we have 2 items for delete + empty verification
        let item_a2 = crate::trash::move_to_trash(&target_a, &paths, &guard).unwrap();
        let (del_cnt, err_d) = execute_trash_delete_step(&tx, &cancel, &[item_a2], &guard);
        assert!(err_d.is_none());
        assert_eq!(del_cnt, 1);
        assert_eq!(crate::trash::list_trash(&paths).unwrap().len(), 1);

        let (empty_cnt, _, err_e) = execute_empty_trash_step(&paths, &guard);
        assert!(err_e.is_none());
        assert_eq!(empty_cnt, 1);
        assert!(crate::trash::list_trash(&paths).unwrap().is_empty());
    }

    #[test]
    fn restore_action_steps_inspect_restore_and_delete_backups() {
        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let guard = SafetyGuard::new(&paths, &Config::default());
        std::fs::create_dir_all(&paths.config_dir).unwrap();

        let target = paths.config_dir.join("restorable.ini");
        std::fs::write(&target, b"key=value").unwrap();
        let archive =
            backup::create_backup("restorable", std::slice::from_ref(&target), &paths).unwrap();
        std::fs::remove_file(&target).unwrap();

        let listed = backup::list_backups(&paths).unwrap();
        assert_eq!(listed.len(), 1);
        let (report_opt, err_res) = execute_restore_backup_step(&archive, &guard);
        assert!(err_res.is_none());
        assert_eq!(report_opt.unwrap().restored_paths, vec![target.clone()]);
        assert_eq!(std::fs::read(&target).unwrap(), b"key=value");

        let (tx, _rx) = mpsc::channel();
        let cancel = AtomicBool::new(false);
        let (deleted_cnt, err_del) = execute_delete_backups_step(
            &tx,
            &cancel,
            std::slice::from_ref(&archive),
            &paths,
            &guard,
        );
        assert!(err_del.is_none());
        assert_eq!(deleted_cnt, 1);
        assert!(backup::list_backups(&paths).unwrap().is_empty());

        // TUI restore-and-prune deletes the archive after restore succeeds and updates state.backups
        std::fs::write(&target, b"key=v2").unwrap();
        let archive2 =
            backup::create_backup("restorable2", std::slice::from_ref(&target), &paths).unwrap();
        std::fs::remove_file(&target).unwrap();

        let mut st = TuiState::new(paths.home.clone(), ViewTab::Apps, true, paths.clone());
        st.backups = backup::list_backups(&paths).unwrap();
        st.marked_backups.insert(archive2.clone());
        let (restored2, removed_arc2, backups2, err2) =
            execute_restore_and_prune_archive_step(&archive2, &paths, &guard);
        assert!(err2.is_none());
        assert_eq!(restored2, vec![target.clone()]);
        assert_eq!(removed_arc2, vec![archive2.clone()]);
        assert!(!archive2.exists());
        assert_eq!(std::fs::read(&target).unwrap(), b"key=v2");

        let _ = apply_restore_done_outcome(
            &mut st,
            "restorable2".into(),
            restored2,
            removed_arc2,
            backups2,
            None,
        );
        assert!(st.backups.is_empty());
        assert!(st.marked_backups.is_empty());
        assert!(st.status_msg.contains("removed archive"));

        // Failed restore leaves corrupt archive untouched
        let corrupt = paths.backup_dir().join("corrupt.tar.gz");
        std::fs::create_dir_all(paths.backup_dir()).unwrap();
        std::fs::write(&corrupt, b"not-a-valid-tar-gz").unwrap();
        let (_r_fail, rem_fail, list_fail, err_fail) =
            execute_restore_and_prune_archive_step(&corrupt, &paths, &guard);
        assert!(err_fail.is_some());
        assert!(rem_fail.is_empty());
        assert!(list_fail.is_none());
        assert!(corrupt.exists());
    }

    #[test]
    fn health_clean_files_and_mimeapps_step_backs_up_deletes_and_edits_atomically() {
        use crate::ui::tui::model::{HealthEntry, HealthKind};

        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let guard = SafetyGuard::new(&paths, &Config::default());
        std::fs::create_dir_all(paths.data_dir.join("applications")).unwrap();
        std::fs::create_dir_all(&paths.config_dir).unwrap();

        let valid_desktop = paths.data_dir.join("applications/valid.desktop");
        std::fs::write(&valid_desktop, "[Desktop Entry]\nName=Valid\nExec=sh\n").unwrap();
        let dead_desktop = paths.data_dir.join("applications/dead.desktop");
        std::fs::write(&dead_desktop, "[Desktop Entry]\nName=Dead\nExec=missing\n").unwrap();
        let mimeapps = paths.config_dir.join("mimeapps.list");
        std::fs::write(
            &mimeapps,
            "[Default Applications]\ntext/plain=valid.desktop;dead.desktop;\n",
        )
        .unwrap();

        let entries = vec![
            HealthEntry {
                id: "desktop:dead".into(),
                kind: HealthKind::BrokenDesktop,
                label: "dead.desktop".into(),
                path: Some(dead_desktop.clone()),
                size_bytes: 50,
                reason: "missing".into(),
            },
            HealthEntry {
                id: "mime:2".into(),
                kind: HealthKind::BrokenMimeapp { line_number: 2 },
                label: "mimeapps.list:2".into(),
                path: Some(mimeapps.clone()),
                size_bytes: 0,
                reason: "broken mime".into(),
            },
        ];

        let (tx, _rx) = mpsc::channel();
        let cancel = AtomicBool::new(false);
        let (done_ids, deleted_paths, backup_note, err) =
            execute_health_files_and_mimeapps_step(&tx, &cancel, &entries, true, &paths, &guard);
        assert!(err.is_none());
        assert_eq!(done_ids.len(), 2);
        assert_eq!(deleted_paths, vec![dead_desktop.clone()]);
        assert!(backup_note.contains("(backup:"));
        assert!(!dead_desktop.exists());
        let updated_mime = std::fs::read_to_string(&mimeapps).unwrap();
        assert!(updated_mime.contains("valid.desktop"));
        assert!(!updated_mime.contains("dead.desktop"));
    }

    #[test]
    fn final_review_partial_mime_cleanup_refreshes_lines_and_bg_loaders() {
        use crate::ui::tui::model::{HealthEntry, HealthKind};

        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let guard = SafetyGuard::new(&paths, &Config::default());
        std::fs::create_dir_all(paths.data_dir.join("applications")).unwrap();
        std::fs::create_dir_all(&paths.config_dir).unwrap();
        let mimeapps = paths.config_dir.join("mimeapps.list");
        std::fs::write(
            &mimeapps,
            "[Default Applications]\ntext/plain=gone1.desktop;\ntext/html=gone2.desktop;\n",
        )
        .unwrap();

        let only_first = vec![HealthEntry {
            id: "mime:2".into(),
            kind: HealthKind::BrokenMimeapp { line_number: 2 },
            label: "mimeapps.list:2".into(),
            path: Some(mimeapps.clone()),
            size_bytes: 0,
            reason: "broken".into(),
        }];
        let (tx, _rx) = mpsc::channel();
        let cancel = AtomicBool::new(false);
        let outcome = execute_health_clean_outcome(
            &tx,
            &cancel,
            Vec::new(),
            0,
            &only_first,
            false,
            &paths,
            &guard,
        );
        match outcome {
            ActionOutcome::HealthCleanDone {
                updated_mimeapps: Some(refreshed),
                ..
            } => {
                assert_eq!(refreshed.len(), 1);
                assert_eq!(refreshed[0].line_number, 2);
                assert!(refreshed[0].line_preview.contains("gone2.desktop"));
            }
            _ => panic!("expected HealthCleanDone with updated_mimeapps"),
        }

        // Background loader helpers return trash, backups, and backup manifest without blocking caller thread
        let src = paths.home.join("file.txt");
        std::fs::create_dir_all(&paths.home).unwrap();
        std::fs::write(&src, b"hello").unwrap();
        let arc = backup::create_backup("file", std::slice::from_ref(&src), &paths).unwrap();
        crate::trash::move_to_trash(&src, &paths, &guard).unwrap();

        let trash_rx = spawn_bg_trash_load(paths.clone());
        let back_rx = spawn_bg_backups_load(paths.clone());
        let sum = backup::list_backups(&paths).unwrap().remove(0);
        let insp_rx = spawn_bg_backup_inspect(sum);

        assert!(matches!(
            trash_rx.recv().unwrap(),
            BgLoadMessage::TrashLoaded(Ok(items)) if items.len() == 1
        ));
        assert!(matches!(
            back_rx.recv().unwrap(),
            BgLoadMessage::BackupsLoaded(Ok(list)) if list.len() == 1 && list[0].archive_path == arc
        ));
        assert!(matches!(
            insp_rx.recv().unwrap(),
            BgLoadMessage::BackupInspected { entries: Ok(e), .. } if e.len() == 1
        ));
    }

    #[test]
    fn partial_health_manager_error_still_cleans_valid_file_targets() {
        use crate::ui::tui::model::{HealthEntry, HealthKind};

        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let guard = SafetyGuard::new(&paths, &Config::default());
        std::fs::create_dir_all(paths.data_dir.join("applications")).unwrap();
        let dead = paths.data_dir.join("applications/dead.desktop");
        std::fs::write(&dead, "[Desktop Entry]\nName=Dead\nExec=missing\n").unwrap();

        let entries = vec![
            HealthEntry {
                id: "mgr:badpkg".into(),
                kind: HealthKind::ManagerOrphan {
                    manager: "nonexistent-mgr".into(),
                    package: "badpkg".into(),
                },
                label: "badpkg".into(),
                path: None,
                size_bytes: 0,
                reason: "orphan pkg".into(),
            },
            HealthEntry {
                id: "desktop:dead".into(),
                kind: HealthKind::BrokenDesktop,
                label: "dead.desktop".into(),
                path: Some(dead.clone()),
                size_bytes: 40,
                reason: "missing".into(),
            },
        ];

        let (tx, _rx) = mpsc::channel();
        let cancel = AtomicBool::new(false);
        let outcome = execute_health_clean_outcome_with_errors(
            &tx,
            &cancel,
            Vec::new(),
            0,
            vec!["[nonexistent-mgr] badpkg: unknown package manager".into()],
            &entries,
            false,
            SizeMode::DiskUsage,
            &paths,
            &guard,
        );
        match outcome {
            ActionOutcome::HealthCleanDone {
                completed_ids,
                deleted_paths,
                error: Some((_, msg)),
                ..
            } => {
                assert!(completed_ids.contains(&"desktop:dead".to_string()));
                assert_eq!(deleted_paths, vec![dead.clone()]);
                assert!(!dead.exists());
                assert!(msg.contains("badpkg"));
            }
            _ => panic!("expected HealthCleanDone with partial error"),
        }
    }

    #[test]
    fn remove_targets_step_continues_past_errors_and_perm_denied_opens_sudo_confirm() {
        #[cfg(unix)]
        use std::os::unix::fs::PermissionsExt;

        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let cfg = Config::default();
        let guard = SafetyGuard::new(&paths, &cfg);

        // Provide mock `sudo` binary in paths.path_dirs[0]
        std::fs::create_dir_all(&paths.path_dirs[0]).unwrap();
        let sudo_bin = paths.path_dirs[0].join("sudo");
        std::fs::write(&sudo_bin, b"#!/bin/sh\nexit 0\n").unwrap();
        #[cfg(unix)]
        std::fs::set_permissions(&sudo_bin, std::fs::Permissions::from_mode(0o755)).unwrap();

        let valid = paths.cache_dir.join("removable-cache");
        std::fs::create_dir_all(&valid).unwrap();
        std::fs::write(valid.join("blob"), b"data").unwrap();

        // When first target fails guardrail, remove_targets_step still removes later valid target
        let (tx, _rx) = mpsc::channel();
        let cancel = AtomicBool::new(false);
        let protected_target = PathBuf::from("/usr/bin/nonexistent-smfl-test");
        let step = remove_targets_step(
            &tx,
            &cancel,
            "Delete",
            &[protected_target, valid.clone()],
            &paths,
            &guard,
        );
        assert!(step.error.is_some());
        assert_eq!(step.removed, vec![valid.clone()]);
        assert!(!valid.exists());

        // When perm_denied paths remain without other errors, finish_with_perm_denied opens ConfirmSudoRemove
        let mut st = TuiState::new(paths.home.clone(), ViewTab::Apps, true, paths.clone());
        let root_path = paths.system_opt.join("manual-app");
        let opened = finish_with_perm_denied(
            &mut st,
            vec![root_path.clone()],
            None,
            "Purge Error",
            &paths,
        );
        assert!(opened);
        assert!(st.status_msg.contains("No skips them safely"));
        assert!(matches!(
            st.popup,
            Popup::ConfirmSudoRemove { ref targets, confirm_yes: false, .. }
                if targets == &vec![root_path]
        ));
    }
}
