use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;

use crate::paths::SystemPaths;
use crate::pkgmanager::{RealCommandRunner, uninstall_via_manager};
use crate::process::RunningProcess;
use crate::safety::SafetyGuard;
use crate::scanner::references::ConfigReference;
use crate::ui::tui::TerminalGuard;
use crate::ui::tui::model::{Popup, TuiState};
use crate::ui::tui::scanner_bg::AppFootprint;

mod batch;
mod helpers;

use super::worker::{
    done_msg, measure_paths_unique, measure_reclaimed_bytes, remove_targets_step, run_backup_step,
    run_suspended, spawn_action_worker, validate_targets_deletable,
};
use super::{ActionMessage, ActionOutcome};
use crate::error::Result;

pub(super) use batch::continue_batch_after_backup;
pub(in crate::ui::tui) use batch::start_batch_purge_action;
pub(super) use helpers::{
    apply_mime_cleanup_for_apps, collect_purge_paths, retain_only_standalone_paths,
};
pub(in crate::ui::tui) use helpers::{collect_purge_config_refs, collect_purge_preflight};
use helpers::{retain_non_failed_manager_paths, stop_app_processes_after_backup};

#[allow(clippy::too_many_arguments)]
pub(in crate::ui::tui) fn start_purge_app_action(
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
                if cancel.load(Ordering::Relaxed) {
                    let _ = tx.send(done_msg(ActionOutcome::PurgeBackupReady {
                        app,
                        all_paths,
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

    continue_purge_after_backup(
        term,
        state,
        app,
        all_paths,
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

#[allow(clippy::too_many_arguments)]
pub(super) fn continue_purge_after_backup(
    term: &mut TerminalGuard,
    state: &mut TuiState,
    app: AppFootprint,
    mut all_paths: Vec<PathBuf>,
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
    if has_native && partial_pkg_failure && succeeded_native == 0 {
        if has_standalone {
            retain_only_standalone_paths(&mut all_paths, &app);
            if all_paths.is_empty() {
                state.popup = Popup::Notice {
                    title: "Package Removal Failed".into(),
                    message: pkg_errors.join("; "),
                    is_error: true,
                };
                return Ok(());
            }
        } else {
            state.popup = Popup::Notice {
                title: "Package Removal Failed".into(),
                message: pkg_errors.join("; "),
                is_error: true,
            };
            return Ok(());
        }
    } else if partial_pkg_failure {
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
            let pre_bytes = measure_paths_unique(&all_paths, size_mode);
            let step = remove_targets_step(
                &tx,
                &cancel,
                "Purging Residuals",
                &all_paths,
                &paths_c,
                &guard_c,
            );
            let reclaimed_actual =
                measure_reclaimed_bytes(pre_bytes, &all_paths, &step.removed, size_mode);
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
