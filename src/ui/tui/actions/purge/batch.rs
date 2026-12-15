use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;

use crate::error::Result;
use crate::paths::SystemPaths;
use crate::pkgmanager::{RealCommandRunner, uninstall_via_manager};
use crate::process::RunningProcess;
use crate::safety::SafetyGuard;
use crate::scanner::references::ConfigReference;
use crate::ui::tui::TerminalGuard;
use crate::ui::tui::model::TuiState;
use crate::ui::tui::scanner_bg::AppFootprint;

use super::super::worker::{
    done_msg, measure_paths_unique, measure_reclaimed_bytes, remove_targets_step, run_backup_step,
    run_suspended, spawn_action_worker, validate_targets_deletable,
};
use super::super::{ActionMessage, ActionOutcome};
use super::helpers::{
    collect_purge_paths, retain_non_failed_manager_paths, retain_only_standalone_paths,
    stop_app_processes_after_backup,
};

#[allow(clippy::too_many_arguments)]
pub(in crate::ui::tui) fn start_batch_purge_action(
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
                let mut backup_notes = Vec::with_capacity(apps.len());
                for (idx, (app, targets)) in apps.iter().zip(&app_paths).enumerate() {
                    if cancel.load(Ordering::Relaxed) {
                        let _ = tx.send(done_msg(ActionOutcome::BatchBackupReady {
                            apps,
                            app_paths,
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

    let backup_notes = vec![String::new(); apps.len()];
    continue_batch_after_backup(
        term,
        state,
        apps,
        app_paths,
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
pub(in crate::ui::tui::actions) fn continue_batch_after_backup(
    term: &mut TerminalGuard,
    state: &mut TuiState,
    apps: Vec<AppFootprint>,
    mut app_paths: Vec<Vec<PathBuf>>,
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
            let app_has_standalone = app.packages.iter().any(|p| p.manager == "standalone");
            if app_had_native && app_pkg_failed[idx] && app_succeeded_native == 0 {
                if app_has_standalone {
                    retain_only_standalone_paths(&mut app_paths[idx], app);
                } else {
                    app_paths[idx].clear();
                }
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
            let flat_attempted: Vec<PathBuf> = app_paths.iter().flatten().cloned().collect();
            let pre_bytes = measure_paths_unique(&flat_attempted, size_mode);
            let mut purged_apps = Vec::with_capacity(apps.len());
            let mut succeeded_apps = Vec::new();
            let mut removed_all = Vec::new();
            let mut perm_denied_all = Vec::new();
            let mut file_errors = pkg_errors;
            for ((app, targets), pkg_failed) in apps.into_iter().zip(app_paths).zip(app_pkg_failed)
            {
                if cancel.load(Ordering::Relaxed) {
                    let reclaimed_actual = measure_reclaimed_bytes(
                        pre_bytes,
                        &flat_attempted,
                        &removed_all,
                        size_mode,
                    );
                    let _ = tx.send(done_msg(ActionOutcome::BatchRemoveDone {
                        purged_apps,
                        removed_all,
                        perm_denied: perm_denied_all,
                        reclaimed: reclaimed_actual.saturating_add(uninstalled_bytes),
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
            let reclaimed_actual =
                measure_reclaimed_bytes(pre_bytes, &flat_attempted, &removed_all, size_mode);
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
