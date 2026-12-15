use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::{self, Receiver};

use crate::error::Result;
use crate::paths::SystemPaths;
use crate::pkgmanager::{RealCommandRunner, all_managers, uninstall_via_manager};
use crate::safety::SafetyGuard;
use crate::scanner::{clean_broken_mimeapps_entries_for_file, clean_broken_mimeapps_for_file};
use crate::ui::tui::TerminalGuard;
use crate::ui::tui::model::{HealthEntry, HealthKind, SizeMode, TuiState};

use super::super::worker::{
    combine_remove_error, done_msg, measure_paths_unique, measure_reclaimed_bytes,
    remove_targets_step, run_backup_step, run_suspended, spawn_action_worker,
};
use super::super::{ActionMessage, ActionOutcome};

pub(in crate::ui::tui::actions) fn execute_health_files_and_mimeapps_step(
    tx: &mpsc::Sender<ActionMessage>,
    cancel: &AtomicBool,
    entries: &[HealthEntry],
    do_backup: bool,
    paths: &SystemPaths,
    guard: &SafetyGuard,
) -> (Vec<String>, Vec<PathBuf>, String, Option<String>) {
    let mut fs_entries: Vec<(&HealthEntry, PathBuf)> = Vec::new();
    let mut mime_by_path: BTreeMap<PathBuf, Vec<(&HealthEntry, usize)>> = BTreeMap::new();
    let default_mime_path = paths.config_dir.join("mimeapps.list");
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
                let target_path = entry
                    .path
                    .clone()
                    .unwrap_or_else(|| default_mime_path.clone());
                mime_by_path
                    .entry(target_path)
                    .or_default()
                    .push((entry, *line_number));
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
    for mime_path in mime_by_path.keys() {
        if let Err(err) = guard.check_restorable(mime_path) {
            return (Vec::new(), Vec::new(), String::new(), Some(err.to_string()));
        }
    }

    let mut backup_note = String::new();
    if do_backup && (!fs_targets.is_empty() || !mime_by_path.is_empty()) {
        let mut backup_targets = fs_targets.clone();
        for mime_path in mime_by_path.keys() {
            if mime_path.exists() && !backup_targets.contains(mime_path) {
                backup_targets.push(mime_path.clone());
            }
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

    if !mime_by_path.is_empty() {
        let _ = tx.send(ActionMessage::Progress {
            title: "Health Cleanup".into(),
            detail: "Updating mimeapps.list handlers...".into(),
            done: fs_targets.len(),
            total: fs_targets.len() + 1,
        });
        for (mime_path, mime_entries) in &mime_by_path {
            let mut keyed_entries: Vec<(String, Vec<String>)> = Vec::new();
            let mut fallback_lines: Vec<usize> = Vec::new();
            for (entry, line_num) in mime_entries {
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
                clean_broken_mimeapps_entries_for_file(mime_path, paths, &keyed_entries, guard)
            } else {
                Ok(0)
            };
            let fallback_res = if !fallback_lines.is_empty() {
                clean_broken_mimeapps_for_file(mime_path, paths, &fallback_lines, guard)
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
                        Some(format!(
                            "Failed updating {}: {err}",
                            paths.display_path(mime_path)
                        )),
                    );
                }
            }
        }
    }

    (completed_ids, removed_paths, backup_note, None)
}

pub(in crate::ui::tui::actions) fn prune_completed_health_items(
    state: &mut TuiState,
    completed_ids: &[String],
) {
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
pub(in crate::ui::tui::actions) fn execute_health_clean_outcome(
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
pub(in crate::ui::tui::actions) fn execute_health_clean_outcome_with_errors(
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
    let pre_fs = measure_paths_unique(&file_targets, size_mode);
    let (file_ids, deleted_paths, backup_note, err_opt) =
        execute_health_files_and_mimeapps_step(tx, cancel, entries, do_backup, paths, guard);
    let fs_reclaimed = measure_reclaimed_bytes(pre_fs, &file_targets, &deleted_paths, size_mode);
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

#[allow(clippy::too_many_arguments)]
pub(in crate::ui::tui) fn start_health_clean_action(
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
