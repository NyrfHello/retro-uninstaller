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
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use crate::backup;
use crate::config::Config;
use crate::disktree::size::format_bytes;
use crate::error::Result;
use crate::paths::SystemPaths;
use crate::pkgmanager::{
    RealCommandRunner, all_managers, find_path_owners, pacman, uninstall_via_manager,
};
use crate::process::{RunningProcess, find_running_processes, stop_processes};
use crate::safety::SafetyGuard;
use crate::scanner::references::{ConfigReference, clean_mimeapps_references};
use crate::scanner::{
    ScanQuery, clean_broken_mimeapps_entries_for_paths, clean_broken_mimeapps_for_paths,
};
use crate::trash::{self, TrashItem};
use crate::ui::theme::Palette;
use crate::ui::tui::model::{
    HealthEntry, HealthKind, Popup, SizeMode, TuiEffect, TuiState, ViewTab,
};
use crate::ui::tui::scanner_bg::{
    AppFootprint, AppsScanMessage, HealthScanMessage, ScanMessage, spawn_apps_scan, spawn_fs_scan,
    spawn_health_scan,
};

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
    state.deep_scan = deep;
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

enum ActionMessage {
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

enum BgLoadMessage {
    TrashLoaded(std::result::Result<Vec<TrashItem>, String>),
    BackupsLoaded(std::result::Result<Vec<backup::BackupSummary>, String>),
    BackupInspected {
        summary: backup::BackupSummary,
        entries: std::result::Result<Vec<PathBuf>, String>,
    },
}

fn spawn_bg_trash_load(paths: SystemPaths) -> Receiver<BgLoadMessage> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let res = trash::list_trash(&paths).map_err(|e| e.to_string());
        let _ = tx.send(BgLoadMessage::TrashLoaded(res));
    });
    rx
}

fn spawn_bg_backups_load(paths: SystemPaths) -> Receiver<BgLoadMessage> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let res = backup::list_backups(&paths).map_err(|e| e.to_string());
        let _ = tx.send(BgLoadMessage::BackupsLoaded(res));
    });
    rx
}

fn spawn_bg_backup_inspect(summary: backup::BackupSummary) -> Receiver<BgLoadMessage> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let entries = backup::inspect_backup(&summary.archive_path)
            .map(|m| m.entries.into_iter().map(|e| e.original_path).collect())
            .map_err(|e| e.to_string());
        let _ = tx.send(BgLoadMessage::BackupInspected { summary, entries });
    });
    rx
}

fn trigger_fs_rescan(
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

enum ActionOutcome {
    Delete {
        removed: Vec<PathBuf>,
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

fn remove_targets_step(
    tx: &mpsc::Sender<ActionMessage>,
    cancel: &AtomicBool,
    title: &str,
    targets: &[PathBuf],
    paths: &SystemPaths,
    guard: &SafetyGuard,
) -> (Vec<PathBuf>, Option<String>) {
    let mut removed = Vec::new();
    let total = targets.len();
    for (idx, p) in targets.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return (removed, Some("Operation cancelled by user.".into()));
        }
        let _ = tx.send(ActionMessage::Progress {
            title: title.to_string(),
            detail: format!("Removing {}", paths.display_path(p)),
            done: idx,
            total,
        });
        match guard.safe_remove(p) {
            Ok(()) => removed.push(p.clone()),
            Err(err) => {
                return (
                    removed,
                    Some(format!("Failed removing {}: {err}", paths.display_path(p))),
                );
            }
        }
    }
    (removed, None)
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

fn start_restore_backup_action(
    state: &mut TuiState,
    summary: backup::BackupSummary,
    _paths: &SystemPaths,
    guard: &SafetyGuard,
    action_cancel: &mut Arc<AtomicBool>,
    action_rx: &mut Option<Receiver<ActionMessage>>,
) {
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
            let (report_opt, err_opt) =
                execute_restore_backup_step(&summary.archive_path, &guard_c);
            let restored = report_opt.map(|r| r.restored_paths).unwrap_or_default();
            let _ = tx.send(done_msg(ActionOutcome::RestoreDone {
                target: target_label,
                restored,
                error: err_opt.map(|m| ("Restore Error".into(), m)),
            }));
        },
    );
}

fn start_delete_backups_action(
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

    let (removed_paths, err_opt) =
        remove_targets_step(tx, cancel, "Health Cleanup", &fs_targets, paths, guard);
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

fn collect_purge_preflight(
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

fn start_health_clean_action(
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
            term.suspend()?;
            let res = uninstall_via_manager(&pkg, &runner, guard, false);
            term.resume()?;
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

fn start_trash_action(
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

fn start_trash_restore_action(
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

fn start_trash_delete_action(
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

fn start_empty_trash_action(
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
fn start_delete_action(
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
            let (removed, err_opt) =
                remove_targets_step(&tx, &cancel, "Deleting Files", &targets, &paths_c, &guard_c);
            let _ = tx.send(done_msg(ActionOutcome::Delete {
                removed,
                reclaimed,
                backup_note,
                error: err_opt.map(|m| ("Deletion Error".into(), m)),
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
fn start_purge_app_action(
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
            term.suspend()?;
            let res = uninstall_via_manager(pkg, &runner, guard, false);
            term.resume()?;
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
    spawn_action_worker(
        state,
        "Purging Residuals",
        &format!("Removing '{app_name}' files..."),
        total,
        action_cancel,
        action_rx,
        move |tx, cancel| {
            let (removed, err_opt) = remove_targets_step(
                &tx,
                &cancel,
                "Purging Residuals",
                &all_paths,
                &paths_c,
                &guard_c,
            );
            let mut errs = pkg_errors;
            if let Some(m) = err_opt {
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
                removed,
                reclaimed,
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
fn start_batch_purge_action(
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
                term.suspend()?;
                let res = uninstall_via_manager(pkg, &runner, guard, false);
                term.resume()?;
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
            let mut file_errors = pkg_errors;
            for ((app, targets), pkg_failed) in apps.into_iter().zip(app_paths).zip(app_pkg_failed)
            {
                if cancel.load(Ordering::Relaxed) {
                    let _ = tx.send(done_msg(ActionOutcome::BatchRemoveDone {
                        purged_apps,
                        removed_all,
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
                let (removed, err_opt) = remove_targets_step(
                    &tx,
                    &cancel,
                    &format!("Purging {}", app.name),
                    &targets,
                    &paths_c,
                    &guard_c,
                );
                removed_all.extend(removed.iter().cloned());
                let full_purge = (purge_native
                    || !app.packages.iter().any(|p| p.manager != "standalone"))
                    && !pkg_failed;
                let had_err = err_opt.is_some();
                purged_apps.push((app.name.clone(), removed, full_purge && !had_err));
                if !had_err && !pkg_failed {
                    succeeded_apps.push(app);
                }
                if let Some(msg) = err_opt {
                    file_errors.push(msg);
                }
            }
            let combined_err = if file_errors.is_empty() {
                None
            } else {
                Some(("Batch Purge Error".into(), file_errors.join("; ")))
            };
            let _ = tx.send(done_msg(ActionOutcome::BatchRemoveDone {
                purged_apps,
                removed_all,
                reclaimed: reclaimed.saturating_add(uninstalled_bytes),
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

fn handle_action_outcome(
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
            reclaimed,
            backup_note,
            error,
        } => {
            state.remove_deleted_paths(&removed);
            if let Some((title, msg)) = error {
                state.popup = Popup::Notice {
                    title,
                    message: msg,
                    is_error: true,
                };
            } else {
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
            if let Some((title, msg)) = error {
                state.remove_deleted_paths(&removed);
                if partial_pkg_failure && clean_mimeapps {
                    let mut cleaned_app = app.clone();
                    cleaned_app.packages.retain(|p| {
                        !failed_managers
                            .iter()
                            .any(|(m, c)| *m == p.manager && *c == p.canonical_id)
                    });
                    if !cleaned_app.packages.is_empty() {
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
                state.popup = Popup::Notice {
                    title,
                    message: msg,
                    is_error: true,
                };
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
            if let Some((title, msg)) = error {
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
                state.popup = Popup::Notice {
                    title,
                    message: msg,
                    is_error: true,
                };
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
            error,
        } => {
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
                state.status_msg = format!("Restored {} path(s) from '{target}'", restored.len());
            }
        }
        ActionOutcome::DeleteBackupsDone {
            deleted_count,
            deleted_paths,
            backups_list,
            error,
        } => {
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
                state.remove_deleted_paths(&deleted_paths);
            }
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
    use super::*;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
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
        let (removed_cancel, err_cancel) = remove_targets_step(
            &tx,
            &cancel_on,
            "Delete",
            std::slice::from_ref(&doomed_b),
            &paths,
            &guard,
        );
        assert!(removed_cancel.is_empty());
        assert_eq!(err_cancel.as_deref(), Some("Operation cancelled by user."));
        assert!(doomed_b.exists());

        // Normal removal deletes all targets and emits ActionMessage::Progress
        let cancel_off = AtomicBool::new(false);
        let (removed_ok, err_ok) = remove_targets_step(
            &tx,
            &cancel_off,
            "Delete",
            &[doomed_a.clone(), doomed_b.clone()],
            &paths,
            &guard,
        );
        assert!(err_ok.is_none());
        assert_eq!(removed_ok, vec![doomed_a.clone(), doomed_b.clone()]);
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
}
