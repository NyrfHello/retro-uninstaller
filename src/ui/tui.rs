mod actions;
pub mod model;
pub mod render;
pub mod scanner_bg;

use crossterm::event::{self, Event, KeyEventKind};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use ratatui::widgets::ListState;
use std::collections::HashSet;
use std::io::{Stdout, stdout};
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::sync::Once;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use crate::config::Config;
use crate::error::Result;
use crate::paths::SystemPaths;
use crate::pkgmanager::{RealCommandRunner, find_path_owners};
use crate::safety::SafetyGuard;
use crate::ui::theme::Palette;
use crate::ui::tui::model::{Popup, TuiEffect, TuiState, ViewTab};
use crate::ui::tui::scanner_bg::{
    AppsScanMessage, HealthScanMessage, ScanMessage, spawn_apps_scan, spawn_fs_scan,
    spawn_health_scan,
};
use actions::*;

static PANIC_HOOK_INIT: Once = Once::new();
static RAW_PANIC_GUARD: AtomicBool = AtomicBool::new(false);

fn install_panic_restore_hook() {
    PANIC_HOOK_INIT.call_once(|| {
        let prev = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if RAW_PANIC_GUARD.swap(false, Ordering::SeqCst) {
                let _ = disable_raw_mode();
                let _ = execute!(stdout(), crossterm::cursor::Show, LeaveAlternateScreen);
            }
            prev(info);
        }));
    });
}

struct TerminalGuard {
    terminal: Terminal<CrosstermBackend<Stdout>>,
    raw_active: bool,
}

impl TerminalGuard {
    fn enter() -> Result<Self> {
        install_panic_restore_hook();
        enable_raw_mode()?;
        RAW_PANIC_GUARD.store(true, Ordering::SeqCst);

        let mut out = stdout();
        if let Err(err) = execute!(out, EnterAlternateScreen) {
            RAW_PANIC_GUARD.store(false, Ordering::SeqCst);
            let _ = disable_raw_mode();
            return Err(err.into());
        }
        let backend = CrosstermBackend::new(out);
        let terminal = match Terminal::new(backend) {
            Ok(t) => t,
            Err(err) => {
                RAW_PANIC_GUARD.store(false, Ordering::SeqCst);
                let _ = execute!(stdout(), LeaveAlternateScreen);
                let _ = disable_raw_mode();
                return Err(err.into());
            }
        };
        Ok(Self {
            terminal,
            raw_active: true,
        })
    }

    fn suspend(&mut self) -> Result<()> {
        if self.raw_active {
            let _ = self.terminal.show_cursor();
            execute!(self.terminal.backend_mut(), LeaveAlternateScreen)?;
            disable_raw_mode()?;
            self.raw_active = false;
            RAW_PANIC_GUARD.store(false, Ordering::SeqCst);
        }
        Ok(())
    }

    fn resume(&mut self) -> Result<()> {
        if !self.raw_active {
            enable_raw_mode()?;
            self.raw_active = true;
            RAW_PANIC_GUARD.store(true, Ordering::SeqCst);
            execute!(self.terminal.backend_mut(), EnterAlternateScreen)?;
            self.terminal.clear()?;
        }
        Ok(())
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        if self.raw_active {
            RAW_PANIC_GUARD.store(false, Ordering::SeqCst);
            let _ = self.terminal.show_cursor();
            let _ = execute!(self.terminal.backend_mut(), LeaveAlternateScreen);
            let _ = disable_raw_mode();
        }
    }
}

fn initial_fs_scan_root(start_dir: &std::path::Path) -> PathBuf {
    if ["/mnt", "/media", "/run/media"]
        .iter()
        .any(|m| start_dir.starts_with(m))
    {
        start_dir.to_path_buf()
    } else {
        PathBuf::from("/")
    }
}

#[allow(clippy::too_many_arguments)]
pub fn run_tui(
    scan_root: PathBuf,
    initial_tab: ViewTab,
    initial_app_filter: Option<String>,
    auto_backup: bool,
    deep: bool,
    paths: &SystemPaths,
    config: &Config,
    guard: &SafetyGuard,
    palette: Palette,
) -> Result<()> {
    let mut term = TerminalGuard::enter()?;
    let mut active_config = config.clone();
    let mut active_palette = palette;
    let fs_scan_root = initial_fs_scan_root(&scan_root);
    let mut state = TuiState::new(
        fs_scan_root.clone(),
        initial_tab,
        auto_backup,
        paths.clone(),
    );
    if deep {
        state.deep_scan = true;
    }
    state.pending_fs_target = Some(scan_root);
    state.fs_scanning = true;
    state.apply_config(&active_config, active_palette);
    if let Some(ref f) = initial_app_filter {
        state.filter_query = f.clone();
    }

    let mut list_state = ListState::default();
    let mut fs_cancel = Arc::new(AtomicBool::new(false));
    let mut fs_rx: Option<Receiver<ScanMessage>> = Some(spawn_fs_scan(
        fs_scan_root,
        paths.clone(),
        Arc::clone(&fs_cancel),
    ));

    let mut apps_cancel = Arc::new(AtomicBool::new(false));
    let mut apps_rx: Option<Receiver<AppsScanMessage>> = if initial_tab == ViewTab::Apps {
        Some(spawn_apps_scan(
            paths.clone(),
            active_config.clone(),
            guard.clone(),
            state.deep_scan,
            Arc::clone(&apps_cancel),
        ))
    } else {
        None
    };

    let mut action_cancel = Arc::new(AtomicBool::new(false));
    let mut action_rx: Option<Receiver<ActionMessage>> = None;
    let mut health_cancel = Arc::new(AtomicBool::new(false));
    let mut health_rx: Option<Receiver<HealthScanMessage>> = None;
    let mut bg_rxs: Vec<Receiver<BgLoadMessage>> = Vec::new();

    let mut pending_app = initial_app_filter;
    let mut needs_redraw = true;
    let mut running = true;
    let mut search_blink_at = Instant::now();

    while running {
        if let Some(ref rx) = fs_rx {
            let mut finished = false;
            while let Ok(msg) = rx.try_recv() {
                needs_redraw = true;
                match msg {
                    ScanMessage::Progress(p) => state.fs_progress = p,
                    ScanMessage::Finished(tree) => {
                        state.set_fs_tree(tree);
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
                fs_rx = None;
            }
        }

        if let Some(ref rx) = apps_rx {
            let mut finished = false;
            while let Ok(msg) = rx.try_recv() {
                needs_redraw = true;
                match msg {
                    AppsScanMessage::Progress(p) => state.apps_progress = p,
                    AppsScanMessage::Finished(apps) => {
                        state.apps = apps;
                        state.apps_scanning = false;
                        state.apps_loaded = true;
                        state.refresh_path_mtimes();
                        if let Some(target_app) = pending_app.take() {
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
                apps_rx = None;
            }
        }

        if let Some(ref rx) = health_rx {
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
                health_rx = None;
            }
        }

        if !bg_rxs.is_empty() {
            let mut next_rxs = Vec::with_capacity(bg_rxs.len());
            for rx in bg_rxs.drain(..) {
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
                                state.popup = Popup::Notice {
                                    title: "Backup Inspect Failed".into(),
                                    message: err,
                                    is_error: true,
                                };
                            }
                        }
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => {
                        next_rxs.push(rx);
                    }
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {}
                }
            }
            bg_rxs = next_rxs;
        }

        if let Some(ref rx) = action_rx {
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
                        finished_outcomes.push(*outcome);
                    }
                }
            }
            if !finished_outcomes.is_empty() {
                action_rx = None;
                let mut needs_fs_rescan = false;
                for outcome in finished_outcomes {
                    if handle_action_outcome(
                        &mut term,
                        &mut state,
                        outcome,
                        paths,
                        guard,
                        &mut action_cancel,
                        &mut action_rx,
                    )? {
                        needs_fs_rescan = true;
                    }
                }
                if needs_fs_rescan {
                    trigger_fs_rescan(&mut state, paths, &mut fs_cancel, &mut fs_rx);
                }
            }
        }

        if state.fs_scanning || state.apps_scanning || state.health_scanning || state.action_running
        {
            state.spinner_tick = state.spinner_tick.wrapping_add(1);
            needs_redraw = true;
        }
        if state.filter_active && search_blink_at.elapsed() >= Duration::from_millis(500) {
            state.search_cursor_on = !state.search_cursor_on;
            search_blink_at = Instant::now();
            needs_redraw = true;
        }

        if needs_redraw {
            let sz = term.terminal.size()?;
            state.page_size = render::visible_list_height(sz.width, sz.height);
            term.terminal
                .draw(|frame| render::draw(frame, &state, &mut list_state, &active_palette))?;
            needs_redraw = false;
        }

        let poll_wait = if state.fs_scanning
            || state.apps_scanning
            || state.health_scanning
            || state.action_running
        {
            Duration::from_millis(50)
        } else {
            Duration::from_millis(100)
        };
        if event::poll(poll_wait)? {
            // Drain all already-queued key/resize events before drawing so fast repeats stop on release
            loop {
                match event::read()? {
                    Event::Resize(_, _) => {
                        needs_redraw = true;
                    }
                    Event::Key(key) if should_process_key(key.kind) => {
                        let had_popup = !matches!(state.popup, Popup::None);
                        let eff = state.handle_key(key, guard);
                        if state.filter_active {
                            search_blink_at = Instant::now();
                        }
                        needs_redraw = true;
                        let stop_drain = should_break_drain(&eff, had_popup, &state);
                        match eff {
                            TuiEffect::None => {}
                            TuiEffect::Quit => {
                                fs_cancel.store(true, Ordering::Relaxed);
                                apps_cancel.store(true, Ordering::Relaxed);
                                health_cancel.store(true, Ordering::Relaxed);
                                action_cancel.store(true, Ordering::Relaxed);
                                running = false;
                                break;
                            }
                            TuiEffect::CancelScan => {
                                if state.action_running {
                                    action_cancel.store(true, Ordering::Relaxed);
                                    state.status_msg = "Cancelling operation...".into();
                                } else if health_rx.is_some() && !state.health_scanning {
                                    health_cancel.store(true, Ordering::Relaxed);
                                    health_rx = None;
                                    state.status_msg = "Health scan aborted.".into();
                                } else {
                                    match state.active_tab {
                                        ViewTab::Files => {
                                            fs_cancel.store(true, Ordering::Relaxed);
                                            state.fs_scanning = false;
                                            state.pending_fs_target = None;
                                            fs_rx = None;
                                        }
                                        ViewTab::Apps => {
                                            apps_cancel.store(true, Ordering::Relaxed);
                                            state.apps_scanning = false;
                                            apps_rx = None;
                                        }
                                    }
                                    state.status_msg = "Scan aborted.".into();
                                }
                            }
                            TuiEffect::StartFsScan(new_root) => {
                                fs_cancel.store(true, Ordering::Relaxed);
                                fs_cancel = Arc::new(AtomicBool::new(false));
                                state.fs_scanning = true;
                                state.fs_progress = Default::default();
                                fs_rx = Some(spawn_fs_scan(
                                    new_root,
                                    paths.clone(),
                                    Arc::clone(&fs_cancel),
                                ));
                            }
                            TuiEffect::StartAppsScan => {
                                apps_cancel.store(true, Ordering::Relaxed);
                                apps_cancel = Arc::new(AtomicBool::new(false));
                                state.apps_scanning = true;
                                state.apps_progress = Default::default();
                                apps_rx = Some(spawn_apps_scan(
                                    paths.clone(),
                                    active_config.clone(),
                                    guard.clone(),
                                    state.deep_scan,
                                    Arc::clone(&apps_cancel),
                                ));
                            }
                            TuiEffect::StartHealthScan => {
                                health_cancel.store(true, Ordering::Relaxed);
                                health_cancel = Arc::new(AtomicBool::new(false));
                                state.health_scanning = true;
                                health_rx = Some(spawn_health_scan(
                                    paths.clone(),
                                    active_config.clone(),
                                    guard.clone(),
                                    Arc::clone(&health_cancel),
                                ));
                            }
                            TuiEffect::ExecuteHealthClean {
                                entries,
                                backup: do_backup,
                            } => {
                                start_health_clean_action(
                                    &mut term,
                                    &mut state,
                                    entries,
                                    do_backup,
                                    paths,
                                    guard,
                                    &mut action_cancel,
                                    &mut action_rx,
                                )?;
                            }
                            TuiEffect::LoadBackups => {
                                state.status_msg = "Loading rollback backups...".into();
                                bg_rxs.push(spawn_bg_backups_load(paths.clone()));
                            }
                            TuiEffect::InspectBackupArchive(summary) => {
                                state.status_msg = "Inspecting backup archive...".into();
                                bg_rxs.push(spawn_bg_backup_inspect(summary));
                            }
                            TuiEffect::ExecuteRestoreBackup(summary) => {
                                start_restore_backup_action(
                                    &mut state,
                                    summary,
                                    paths,
                                    guard,
                                    &mut action_cancel,
                                    &mut action_rx,
                                );
                            }
                            TuiEffect::ExecuteDeleteBackups(archive_paths) => {
                                start_delete_backups_action(
                                    &mut state,
                                    archive_paths,
                                    paths,
                                    guard,
                                    &mut action_cancel,
                                    &mut action_rx,
                                );
                            }
                            TuiEffect::LoadTrash => {
                                state.status_msg = "Loading Trash...".into();
                                bg_rxs.push(spawn_bg_trash_load(paths.clone()));
                            }
                            TuiEffect::ExecuteTrash { targets, label } => {
                                start_trash_action(
                                    &mut state,
                                    targets,
                                    label,
                                    paths,
                                    guard,
                                    &mut action_cancel,
                                    &mut action_rx,
                                );
                            }
                            TuiEffect::ExecuteTrashRestore { items } => {
                                start_trash_restore_action(
                                    &mut state,
                                    items,
                                    paths,
                                    guard,
                                    &mut action_cancel,
                                    &mut action_rx,
                                );
                            }
                            TuiEffect::ExecuteTrashDelete { items } => {
                                start_trash_delete_action(
                                    &mut state,
                                    items,
                                    paths,
                                    guard,
                                    &mut action_cancel,
                                    &mut action_rx,
                                );
                            }
                            TuiEffect::ExecuteEmptyTrash => {
                                start_empty_trash_action(
                                    &mut state,
                                    paths,
                                    guard,
                                    &mut action_cancel,
                                    &mut action_rx,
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
                                let (procs, required_by, removal_preview) = collect_purge_preflight(
                                    &state.apps,
                                    std::slice::from_ref(&app_name),
                                    paths,
                                );
                                state.open_confirm_purge_app_with_deps(
                                    &app_name,
                                    procs,
                                    required_by,
                                    removal_preview,
                                );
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
                                    &mut state,
                                    targets,
                                    label,
                                    do_backup,
                                    paths,
                                    guard,
                                    &mut action_cancel,
                                    &mut action_rx,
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
                                    &mut term,
                                    &mut state,
                                    app,
                                    do_backup,
                                    purge_native,
                                    stop_procs,
                                    references,
                                    clean_mimeapps,
                                    paths,
                                    guard,
                                    &mut action_cancel,
                                    &mut action_rx,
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
                                    &mut term,
                                    &mut state,
                                    apps,
                                    do_backup,
                                    purge_native,
                                    stop_procs,
                                    references,
                                    clean_mimeapps,
                                    paths,
                                    guard,
                                    &mut action_cancel,
                                    &mut action_rx,
                                )?;
                            }
                            TuiEffect::ExecuteSudoRemove { targets } => {
                                if actions::run_sudo_remove_action(
                                    &mut term, &mut state, targets, paths, guard,
                                )? {
                                    trigger_fs_rescan(
                                        &mut state,
                                        paths,
                                        &mut fs_cancel,
                                        &mut fs_rx,
                                    );
                                }
                            }
                            TuiEffect::SaveConfigSettings {
                                auto_backup,
                                theme,
                                confirm_prompt,
                            } => {
                                active_palette = Palette::new(theme);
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
                                    trigger_fs_rescan(
                                        &mut state,
                                        paths,
                                        &mut fs_cancel,
                                        &mut fs_rx,
                                    );
                                }
                            }
                        }
                        if stop_drain {
                            break;
                        }
                    }
                    _ => {}
                }
                if !event::poll(Duration::ZERO)? {
                    break;
                }
            }
        }
    }

    Ok(())
}

fn should_process_key(kind: KeyEventKind) -> bool {
    matches!(kind, KeyEventKind::Press | KeyEventKind::Repeat)
}

fn should_break_drain(eff: &TuiEffect, had_popup: bool, state: &TuiState) -> bool {
    !matches!(eff, TuiEffect::None) || had_popup != !matches!(state.popup, Popup::None)
}
