use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::config::Config;
use crate::error::Result;
use crate::paths::SystemPaths;
use crate::pkgmanager::{RealCommandRunner, find_path_owners};
use crate::safety::SafetyGuard;
use crate::ui::theme::Palette;
use crate::ui::tui::actions::{
    collect_purge_preflight, run_sudo_remove_action, spawn_bg_backup_inspect,
    spawn_bg_backups_load, spawn_bg_trash_load, start_batch_purge_action, start_delete_action,
    start_delete_backups_action, start_empty_trash_action, start_health_clean_action,
    start_purge_app_action, start_restore_backup_action, start_trash_action,
    start_trash_delete_action, start_trash_restore_action, trigger_fs_rescan,
};
use crate::ui::tui::channels::TuiChannels;
use crate::ui::tui::model::{Popup, TuiEffect, TuiState, ViewTab};
use crate::ui::tui::scanner_bg::{spawn_apps_scan, spawn_fs_scan, spawn_health_scan};
use crate::ui::tui::terminal::TerminalGuard;

#[allow(clippy::too_many_arguments)]
pub(super) fn dispatch_effect(
    eff: TuiEffect,
    term: &mut TerminalGuard,
    state: &mut TuiState,
    ch: &mut TuiChannels,
    active_config: &mut Config,
    active_palette: &mut Palette,
    paths: &SystemPaths,
    guard: &SafetyGuard,
    running: &mut bool,
) -> Result<()> {
    match eff {
        TuiEffect::None => {}
        TuiEffect::Quit => {
            ch.cancel_all();
            *running = false;
        }
        TuiEffect::CancelScan => {
            if state.action_running {
                ch.action_cancel.store(true, Ordering::Relaxed);
                state.status_msg = "Cancelling operation...".into();
            } else if ch.health_rx.is_some() && !state.health_scanning {
                ch.health_cancel.store(true, Ordering::Relaxed);
                ch.health_rx = None;
                state.status_msg = "Health scan aborted.".into();
            } else {
                match state.active_tab {
                    ViewTab::Files => {
                        ch.fs_cancel.store(true, Ordering::Relaxed);
                        state.fs_scanning = false;
                        state.pending_fs_target = None;
                        ch.fs_rx = None;
                    }
                    ViewTab::Apps => {
                        ch.apps_cancel.store(true, Ordering::Relaxed);
                        state.apps_scanning = false;
                        ch.apps_rx = None;
                    }
                }
                state.status_msg = "Scan aborted.".into();
            }
        }
        TuiEffect::StartFsScan(new_root) => {
            ch.fs_cancel.store(true, Ordering::Relaxed);
            ch.fs_cancel = Arc::new(AtomicBool::new(false));
            state.fs_scanning = true;
            state.fs_progress = Default::default();
            ch.fs_rx = Some(spawn_fs_scan(
                new_root,
                paths.clone(),
                Arc::clone(&ch.fs_cancel),
            ));
        }
        TuiEffect::StartAppsScan => {
            ch.apps_cancel.store(true, Ordering::Relaxed);
            ch.apps_cancel = Arc::new(AtomicBool::new(false));
            state.apps_scanning = true;
            state.apps_progress = Default::default();
            ch.apps_rx = Some(spawn_apps_scan(
                paths.clone(),
                active_config.clone(),
                guard.clone(),
                state.deep_scan,
                Arc::clone(&ch.apps_cancel),
            ));
        }
        TuiEffect::StartHealthScan => {
            ch.health_cancel.store(true, Ordering::Relaxed);
            ch.health_cancel = Arc::new(AtomicBool::new(false));
            state.health_scanning = true;
            ch.health_rx = Some(spawn_health_scan(
                paths.clone(),
                active_config.clone(),
                guard.clone(),
                Arc::clone(&ch.health_cancel),
            ));
        }
        TuiEffect::ExecuteHealthClean {
            entries,
            backup: do_backup,
        } => {
            start_health_clean_action(
                term,
                state,
                entries,
                do_backup,
                paths,
                guard,
                &mut ch.action_cancel,
                &mut ch.action_rx,
            )?;
        }
        TuiEffect::LoadBackups => {
            state.status_msg = "Loading rollback backups...".into();
            ch.bg_rxs.push(spawn_bg_backups_load(paths.clone()));
        }
        TuiEffect::InspectBackupArchive(summary) => {
            state.status_msg = "Inspecting backup archive...".into();
            ch.bg_rxs.push(spawn_bg_backup_inspect(summary));
        }
        TuiEffect::ExecuteRestoreBackup {
            summary,
            remove_after_restore,
        } => {
            start_restore_backup_action(
                state,
                summary,
                remove_after_restore,
                paths,
                guard,
                &mut ch.action_cancel,
                &mut ch.action_rx,
            );
        }
        TuiEffect::ExecuteDeleteBackups(archive_paths) => {
            start_delete_backups_action(
                state,
                archive_paths,
                paths,
                guard,
                &mut ch.action_cancel,
                &mut ch.action_rx,
            );
        }
        TuiEffect::LoadTrash => {
            state.status_msg = "Loading Trash...".into();
            ch.bg_rxs.push(spawn_bg_trash_load(paths.clone()));
        }
        TuiEffect::ExecuteTrash { targets, label } => {
            start_trash_action(
                state,
                targets,
                label,
                paths,
                guard,
                &mut ch.action_cancel,
                &mut ch.action_rx,
            );
        }
        TuiEffect::ExecuteTrashRestore { items } => {
            start_trash_restore_action(
                state,
                items,
                paths,
                guard,
                &mut ch.action_cancel,
                &mut ch.action_rx,
            );
        }
        TuiEffect::ExecuteTrashDelete { items } => {
            start_trash_delete_action(
                state,
                items,
                paths,
                guard,
                &mut ch.action_cancel,
                &mut ch.action_rx,
            );
        }
        TuiEffect::ExecuteEmptyTrash => {
            start_empty_trash_action(
                state,
                paths,
                guard,
                &mut ch.action_cancel,
                &mut ch.action_rx,
            );
        }
        TuiEffect::InspectPathOwner(target_path) => {
            let runner = RealCommandRunner::from_paths(paths);
            let owners = find_path_owners(&target_path, &runner, paths);
            if let Popup::Info(ref mut info) = state.popup
                && let Some(ref mut relations) = info.relations
            {
                relations.owners = owners;
            }
        }
        TuiEffect::PreparePurgeApp { app_name } => {
            let (procs, required_by, removal_preview) =
                collect_purge_preflight(&state.apps, std::slice::from_ref(&app_name), paths);
            state.open_confirm_purge_app_with_deps(&app_name, procs, required_by, removal_preview);
        }
        TuiEffect::PrepareBatchPurge { app_names } => {
            let (procs, required_by, removal_preview) =
                collect_purge_preflight(&state.apps, &app_names, paths);
            state.open_confirm_purge_batch_with_deps(
                &app_names,
                procs,
                required_by,
                removal_preview,
            );
        }
        TuiEffect::ExecuteDelete {
            targets,
            label,
            backup: do_backup,
        } => {
            start_delete_action(
                state,
                targets,
                label,
                do_backup,
                paths,
                guard,
                &mut ch.action_cancel,
                &mut ch.action_rx,
            );
        }
        TuiEffect::ExecutePurgeApp {
            app,
            backup: do_backup,
            purge_native,
            stop_procs,
            references,
            clean_mimeapps,
        } => {
            start_purge_app_action(
                term,
                state,
                app,
                do_backup,
                purge_native,
                stop_procs,
                references,
                clean_mimeapps,
                paths,
                guard,
                &mut ch.action_cancel,
                &mut ch.action_rx,
            )?;
        }
        TuiEffect::ExecutePurgeBatch {
            apps,
            backup: do_backup,
            purge_native,
            stop_procs,
            references,
            clean_mimeapps,
        } => {
            start_batch_purge_action(
                term,
                state,
                apps,
                do_backup,
                purge_native,
                stop_procs,
                references,
                clean_mimeapps,
                paths,
                guard,
                &mut ch.action_cancel,
                &mut ch.action_rx,
            )?;
        }
        TuiEffect::ExecuteSudoRemove { targets } => {
            if run_sudo_remove_action(term, state, targets, paths, guard)? {
                trigger_fs_rescan(state, paths, &mut ch.fs_cancel, &mut ch.fs_rx);
            }
        }
        TuiEffect::SaveConfigSettings {
            auto_backup,
            theme,
            confirm_prompt,
        } => {
            *active_palette = Palette::new(theme);
            active_config.general.auto_backup = auto_backup;
            active_config.general.theme = theme;
            active_config.general.confirm_prompt = confirm_prompt;
            match active_config.save(paths) {
                Ok(()) => {
                    state.status_msg = format!(
                        "Saved settings to {}",
                        paths.display_path(&paths.app_config_file())
                    );
                }
                Err(err) => {
                    state.popup = Popup::Notice {
                        title: "Config Save Failed".into(),
                        message: err.to_string(),
                        is_error: true,
                    };
                }
            }
        }
        TuiEffect::SpawnShell(dir) => {
            let shell = std::env::var("SHELL")
                .ok()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "/bin/sh".into());
            term.suspend()?;
            let shell_res = Command::new(&shell).current_dir(&dir).status();
            term.resume()?;
            if let Err(err) = shell_res {
                state.popup = Popup::Notice {
                    title: "Shell Spawn Failed".into(),
                    message: format!("Failed to start '{shell}': {err}"),
                    is_error: true,
                };
            } else if state.active_tab == ViewTab::Files {
                trigger_fs_rescan(state, paths, &mut ch.fs_cancel, &mut ch.fs_rx);
            }
        }
    }
    Ok(())
}
