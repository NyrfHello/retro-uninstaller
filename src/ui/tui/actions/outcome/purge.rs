use std::path::PathBuf;

use crate::disktree::size::format_bytes;
use crate::paths::SystemPaths;
use crate::safety::SafetyGuard;
use crate::scanner::references::ConfigReference;
use crate::ui::tui::model::{Popup, TuiState};
use crate::ui::tui::scanner_bg::AppFootprint;

use super::super::purge::apply_mime_cleanup_for_apps;
use super::super::worker::finish_with_perm_denied;

#[allow(clippy::too_many_arguments)]
pub(super) fn handle_purge_remove_done(
    state: &mut TuiState,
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
    paths: &SystemPaths,
    guard: &SafetyGuard,
) {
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
        return;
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
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn handle_batch_remove_done(
    state: &mut TuiState,
    purged_apps: Vec<(String, Vec<PathBuf>, bool)>,
    removed_all: Vec<PathBuf>,
    perm_denied: Vec<PathBuf>,
    reclaimed: u64,
    backup_count: usize,
    succeeded_apps: Vec<AppFootprint>,
    references: Vec<ConfigReference>,
    clean_mimeapps: bool,
    error: Option<(String, String)>,
    paths: &SystemPaths,
    guard: &SafetyGuard,
) {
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
