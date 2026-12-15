use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;

use crate::config::Config;
use crate::error::Result;
use crate::paths::SystemPaths;
use crate::safety::SafetyGuard;
use crate::ui::tui::actions::{
    ActionMessage, BgLoadMessage, handle_action_outcome, trigger_fs_rescan,
};
use crate::ui::tui::model::{Popup, ToolScreen, TuiState, ViewTab};
use crate::ui::tui::scanner_bg::{
    AppsScanMessage, HealthScanMessage, ScanMessage, spawn_apps_scan, spawn_fs_scan,
};
use crate::ui::tui::terminal::TerminalGuard;
use crate::update::{UpdateInfo, spawn_update_check};

pub(super) struct TuiChannels {
    pub(super) fs_cancel: Arc<AtomicBool>,
    pub(super) fs_rx: Option<Receiver<ScanMessage>>,
    pub(super) apps_cancel: Arc<AtomicBool>,
    pub(super) apps_rx: Option<Receiver<AppsScanMessage>>,
    pub(super) health_cancel: Arc<AtomicBool>,
    pub(super) health_rx: Option<Receiver<HealthScanMessage>>,
    pub(super) action_cancel: Arc<AtomicBool>,
    pub(super) action_rx: Option<Receiver<ActionMessage>>,
    pub(super) bg_rxs: Vec<Receiver<BgLoadMessage>>,
    pub(super) update_rx: Option<Receiver<Option<UpdateInfo>>>,
    pub(super) latest_prep_req_id: u64,
    pub(super) pending_app: Option<String>,
}

impl TuiChannels {
    pub(super) fn start(
        fs_scan_root: PathBuf,
        initial_tab: ViewTab,
        initial_app_filter: Option<String>,
        deep_scan: bool,
        paths: &SystemPaths,
        config: &Config,
        guard: &SafetyGuard,
    ) -> Self {
        let fs_cancel = Arc::new(AtomicBool::new(false));
        let fs_rx = Some(spawn_fs_scan(
            fs_scan_root,
            paths.clone(),
            Arc::clone(&fs_cancel),
        ));
        let apps_cancel = Arc::new(AtomicBool::new(false));
        let apps_rx = if initial_tab == ViewTab::Apps {
            Some(spawn_apps_scan(
                paths.clone(),
                config.clone(),
                guard.clone(),
                deep_scan,
                Arc::clone(&apps_cancel),
            ))
        } else {
            None
        };
        Self {
            fs_cancel,
            fs_rx,
            apps_cancel,
            apps_rx,
            health_cancel: Arc::new(AtomicBool::new(false)),
            health_rx: None,
            action_cancel: Arc::new(AtomicBool::new(false)),
            action_rx: None,
            bg_rxs: Vec::new(),
            update_rx: spawn_update_check(paths.clone()),
            latest_prep_req_id: 0,
            pending_app: initial_app_filter,
        }
    }

    pub(super) fn next_prep_req_id(&mut self) -> u64 {
        self.latest_prep_req_id = self.latest_prep_req_id.wrapping_add(1);
        self.latest_prep_req_id
    }

    pub(super) fn cancel_all(&self) {
        self.fs_cancel.store(true, Ordering::Relaxed);
        self.apps_cancel.store(true, Ordering::Relaxed);
        self.health_cancel.store(true, Ordering::Relaxed);
        self.action_cancel.store(true, Ordering::Relaxed);
    }

    pub(super) fn poll_all(
        &mut self,
        term: &mut TerminalGuard,
        state: &mut TuiState,
        paths: &SystemPaths,
        guard: &SafetyGuard,
    ) -> Result<bool> {
        let mut needs_redraw = false;
        needs_redraw |= self.poll_fs_scan(state);
        needs_redraw |= self.poll_apps_scan(state);
        needs_redraw |= self.poll_health_scan(state);
        needs_redraw |= self.poll_bg_loads(state);
        needs_redraw |= self.poll_actions(term, state, paths, guard)?;
        needs_redraw |= self.poll_update_check(state);
        Ok(needs_redraw)
    }

    fn poll_update_check(&mut self, state: &mut TuiState) -> bool {
        let mut needs_redraw = false;
        if let Some(ref rx) = self.update_rx {
            match rx.try_recv() {
                Ok(Some(info)) => {
                    state.pending_update = Some(info);
                    self.update_rx = None;
                    needs_redraw = true;
                }
                Ok(None) | Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.update_rx = None;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        }
        if state.pending_update.is_some()
            && matches!(state.popup, Popup::None)
            && !state.action_running
            && !state.filter_active
            && let Some(info) = state.pending_update.take()
        {
            state.popup = Popup::UpdateAvailable {
                info,
                select_yes: false,
                note: None,
            };
            needs_redraw = true;
        }
        needs_redraw
    }

    fn poll_fs_scan(&mut self, state: &mut TuiState) -> bool {
        let mut needs_redraw = false;
        if let Some(ref rx) = self.fs_rx {
            let mut finished = false;
            while let Ok(msg) = rx.try_recv() {
                needs_redraw = true;
                match msg {
                    ScanMessage::Progress(p) => state.fs_progress = p,
                    ScanMessage::Finished(tree) => {
                        state.set_fs_tree(tree);
                        state.clear_path_kind_cache();
                        state.fs_scanning = false;
                        if let Some(target) = state.pending_fs_target.take() {
                            state.navigate_to_closest_fs_path(&target);
                        } else {
                            state.prune_missing_fs_trail();
                        }
                        state.refresh_path_mtimes();
                        if state.active_tab == ViewTab::Files {
                            state.clamp_cursor();
                        }
                        finished = true;
                    }
                    ScanMessage::Cancelled => {
                        state.fs_scanning = false;
                        state.pending_fs_target = None;
                        state.status_msg = "Scan cancelled.".into();
                        finished = true;
                    }
                    ScanMessage::Error(e) => {
                        state.fs_scanning = false;
                        state.pending_fs_target = None;
                        state.popup = Popup::Notice {
                            title: "Scan Error".into(),
                            message: e,
                            is_error: true,
                        };
                        finished = true;
                    }
                }
            }
            if finished {
                self.fs_rx = None;
            }
        }
        needs_redraw
    }

    fn poll_apps_scan(&mut self, state: &mut TuiState) -> bool {
        let mut needs_redraw = false;
        if let Some(ref rx) = self.apps_rx {
            let mut finished = false;
            while let Ok(msg) = rx.try_recv() {
                needs_redraw = true;
                match msg {
                    AppsScanMessage::Progress(p) => state.apps_progress = p,
                    AppsScanMessage::Finished(apps) => {
                        state.apps = apps;
                        state.clear_path_kind_cache();
                        state.apps_scanning = false;
                        state.apps_loaded = true;
                        state.refresh_path_mtimes();
                        if let Some(target_app) = self.pending_app.take() {
                            let lower = target_app.to_ascii_lowercase();
                            if let Some(found) = state.apps.iter().find(|a| {
                                a.name.to_ascii_lowercase() == lower
                                    || a.name.to_ascii_lowercase().ends_with(&format!(".{lower}"))
                            }) {
                                state.selected_app_name = Some(found.name.clone());
                                state.filter_query.clear();
                            }
                        }
                        if state.active_tab == ViewTab::Apps {
                            state.clamp_cursor();
                        }
                        finished = true;
                    }
                    AppsScanMessage::Cancelled => {
                        state.apps_scanning = false;
                        state.status_msg = "App scan cancelled.".into();
                        finished = true;
                    }
                }
            }
            if finished {
                self.apps_rx = None;
            }
        }
        needs_redraw
    }

    fn poll_health_scan(&mut self, state: &mut TuiState) -> bool {
        let mut needs_redraw = false;
        if let Some(ref rx) = self.health_rx {
            let mut finished = false;
            while let Ok(msg) = rx.try_recv() {
                needs_redraw = true;
                match msg {
                    HealthScanMessage::Finished(report) => {
                        state.apply_health_result(report);
                        finished = true;
                    }
                    HealthScanMessage::Cancelled => {
                        state.health_scanning = false;
                        state.status_msg = "Health scan cancelled.".into();
                        finished = true;
                    }
                    HealthScanMessage::Error(e) => {
                        state.health_scanning = false;
                        state.popup = Popup::Notice {
                            title: "Health Scan Error".into(),
                            message: e,
                            is_error: true,
                        };
                        finished = true;
                    }
                }
            }
            if finished {
                self.health_rx = None;
            }
        }
        needs_redraw
    }

    fn poll_bg_loads(&mut self, state: &mut TuiState) -> bool {
        let mut needs_redraw = false;
        if self.bg_rxs.is_empty() {
            return false;
        }
        let mut next_rxs = Vec::with_capacity(self.bg_rxs.len());
        for rx in self.bg_rxs.drain(..) {
            match rx.try_recv() {
                Ok(msg) => {
                    needs_redraw = true;
                    match msg {
                        BgLoadMessage::TrashLoaded(Ok(items)) => {
                            state.trash_items = items;
                            state.trash_loaded = true;
                            let ids: HashSet<String> =
                                state.trash_items.iter().map(|i| i.id.clone()).collect();
                            state.marked_trash.retain(|id| ids.contains(id));
                            state.clamp_cursor();
                            if state.status_msg == "Loading Trash..." {
                                state.status_msg.clear();
                            }
                        }
                        BgLoadMessage::TrashLoaded(Err(err)) => {
                            if state.status_msg == "Loading Trash..." {
                                state.status_msg.clear();
                            }
                            state.popup = Popup::Notice {
                                title: "Trash Read Error".into(),
                                message: err,
                                is_error: true,
                            };
                        }
                        BgLoadMessage::BackupsLoaded(Ok(list)) => {
                            state.backups = list;
                            state.backups_loaded = true;
                            let valid: HashSet<PathBuf> = state
                                .backups
                                .iter()
                                .map(|b| b.archive_path.clone())
                                .collect();
                            state.marked_backups.retain(|p| valid.contains(p));
                            state.clamp_cursor();
                            if state.status_msg == "Loading rollback backups..." {
                                state.status_msg.clear();
                            }
                        }
                        BgLoadMessage::BackupsLoaded(Err(err)) => {
                            if state.status_msg == "Loading rollback backups..." {
                                state.status_msg.clear();
                            }
                            state.popup = Popup::Notice {
                                title: "Backup List Error".into(),
                                message: err,
                                is_error: true,
                            };
                        }
                        BgLoadMessage::BackupInspected {
                            summary,
                            entries: Ok(entries),
                        } => {
                            state.popup = Popup::BackupManifest {
                                summary,
                                entries,
                                scroll: 0,
                            };
                            if state.status_msg == "Inspecting backup archive..." {
                                state.status_msg.clear();
                            }
                        }
                        BgLoadMessage::BackupInspected {
                            entries: Err(err), ..
                        } => {
                            if state.status_msg == "Inspecting backup archive..." {
                                state.status_msg.clear();
                            }
                            state.popup = Popup::Notice {
                                title: "Backup Inspect Failed".into(),
                                message: err,
                                is_error: true,
                            };
                        }
                        BgLoadMessage::RestorePrepared {
                            req_id,
                            summary,
                            collisions,
                        } => {
                            if req_id != self.latest_prep_req_id {
                                continue;
                            }
                            if state.status_msg.starts_with("Inspecting restore paths in ") {
                                state.status_msg.clear();
                            }
                            if matches!(state.popup, Popup::None)
                                && state.active_screen == Some(ToolScreen::Restore)
                            {
                                match collisions {
                                    Ok(cols) => state.open_confirm_restore(summary, cols),
                                    Err(err) => {
                                        state.popup = Popup::Notice {
                                            title: "Backup Archive Error".into(),
                                            message: format!(
                                                "Cannot inspect {}: {err}",
                                                summary.file_name
                                            ),
                                            is_error: true,
                                        };
                                    }
                                }
                            }
                        }
                        BgLoadMessage::PathOwnerLoaded {
                            target_path,
                            owners,
                        } => {
                            if state.status_msg == "Inspecting package owner..." {
                                state.status_msg.clear();
                            }
                            let expected = state.paths.display_path(&target_path);
                            if let Popup::Info(ref mut info) = state.popup
                                && info.path == expected
                                && let Some(ref mut relations) = info.relations
                            {
                                relations.owners = owners;
                            }
                        }
                        BgLoadMessage::PurgePrepared {
                            req_id,
                            app_name,
                            procs,
                            required_by,
                            removal_preview,
                            references,
                        } => {
                            if req_id != self.latest_prep_req_id {
                                continue;
                            }
                            if state.status_msg.starts_with("Preparing purge") {
                                state.status_msg.clear();
                            }
                            if matches!(state.popup, Popup::None)
                                && state.active_screen.is_none()
                                && state.active_tab == ViewTab::Apps
                            {
                                state.open_confirm_purge_app_with_preflight(
                                    &app_name,
                                    procs,
                                    required_by,
                                    removal_preview,
                                    references,
                                );
                            }
                        }
                        BgLoadMessage::BatchPurgePrepared {
                            req_id,
                            app_names,
                            procs,
                            required_by,
                            removal_preview,
                            references,
                        } => {
                            if req_id != self.latest_prep_req_id {
                                continue;
                            }
                            if state.status_msg.starts_with("Preparing purge") {
                                state.status_msg.clear();
                            }
                            if matches!(state.popup, Popup::None)
                                && state.active_screen.is_none()
                                && state.active_tab == ViewTab::Apps
                            {
                                state.open_confirm_purge_batch_with_preflight(
                                    &app_names,
                                    procs,
                                    required_by,
                                    removal_preview,
                                    references,
                                );
                            }
                        }
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    next_rxs.push(rx);
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {}
            }
        }
        self.bg_rxs = next_rxs;
        needs_redraw
    }

    fn poll_actions(
        &mut self,
        term: &mut TerminalGuard,
        state: &mut TuiState,
        paths: &SystemPaths,
        guard: &SafetyGuard,
    ) -> Result<bool> {
        let mut needs_redraw = false;
        if let Some(ref rx) = self.action_rx {
            let msgs: Vec<ActionMessage> = rx.try_iter().collect();
            let mut finished_outcomes = Vec::new();
            for msg in msgs {
                needs_redraw = true;
                match msg {
                    ActionMessage::Progress {
                        title,
                        detail,
                        done,
                        total,
                    } => {
                        state.action_title = title;
                        state.action_detail = detail;
                        state.action_progress = (done, total);
                    }
                    ActionMessage::Done(outcome) => {
                        state.action_running = false;
                        state.action_quit_warned = false;
                        finished_outcomes.push(*outcome);
                    }
                }
            }
            if !finished_outcomes.is_empty() {
                self.action_rx = None;
                let mut needs_fs_rescan = false;
                for outcome in finished_outcomes {
                    if handle_action_outcome(
                        term,
                        state,
                        outcome,
                        paths,
                        guard,
                        &mut self.action_cancel,
                        &mut self.action_rx,
                    )? {
                        needs_fs_rescan = true;
                    }
                }
                if needs_fs_rescan {
                    trigger_fs_rescan(state, paths, &mut self.fs_cancel, &mut self.fs_rx);
                }
            }
        }
        Ok(needs_redraw)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use tempfile::TempDir;

    #[test]
    fn poll_update_check_queues_while_busy_and_opens_when_idle() {
        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let mut st = TuiState::new(paths.home.clone(), ViewTab::Apps, true, paths);
        let (tx, rx) = mpsc::channel();
        let mut ch = TuiChannels {
            fs_cancel: Arc::new(AtomicBool::new(false)),
            fs_rx: None,
            apps_cancel: Arc::new(AtomicBool::new(false)),
            apps_rx: None,
            health_cancel: Arc::new(AtomicBool::new(false)),
            health_rx: None,
            action_cancel: Arc::new(AtomicBool::new(false)),
            action_rx: None,
            bg_rxs: Vec::new(),
            update_rx: Some(rx),
            latest_prep_req_id: 0,
            pending_app: None,
        };

        let info = UpdateInfo {
            new_version: "0.9.0".into(),
            installed_version: "0.2.23".into(),
            download_url: "https://example.invalid/smfl-linux-x86_64.tar.gz".into(),
            asset_size_bytes: Some(1_048_576),
            sha256_url: None,
        };
        tx.send(Some(info.clone())).unwrap();

        // Queues behind an open popup instead of clobbering it
        st.popup = Popup::Help;
        assert!(ch.poll_update_check(&mut st));
        assert_eq!(st.pending_update.as_ref(), Some(&info));
        assert!(matches!(st.popup, Popup::Help));
        assert!(ch.update_rx.is_none());

        // Opens automatically once UI is idle
        st.popup = Popup::None;
        assert!(ch.poll_update_check(&mut st));
        assert!(st.pending_update.is_none());
        assert!(matches!(
            st.popup,
            Popup::UpdateAvailable {
                select_yes: false,
                ..
            }
        ));
    }
}
