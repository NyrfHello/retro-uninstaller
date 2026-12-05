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
use std::time::Duration;

use crate::backup;
use crate::config::Config;
use crate::disktree::size::format_bytes;
use crate::error::Result;
use crate::paths::SystemPaths;
use crate::pkgmanager::{
    RealCommandRunner, find_path_owners, uninstall_orphan_package, uninstall_via_manager,
};
use crate::process::{RunningProcess, find_running_processes, stop_processes};
use crate::safety::SafetyGuard;
use crate::scanner::ScanQuery;
use crate::scanner::health::{
    HealthItem, HealthTarget, sweep_filesystem_items, sweep_orphan_packages,
};
use crate::scanner::references::ConfigReference;
use crate::ui::theme::Palette;
use crate::ui::tui::model::{Popup, SizeMode, TuiEffect, TuiState, ViewTab};
use crate::ui::tui::scanner_bg::{
    AppsScanMessage, HealthScanMessage, ScanMessage, spawn_apps_scan, spawn_fs_scan,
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
    let mut state = TuiState::new(scan_root.clone(), initial_tab, auto_backup, paths.clone());
    state.apply_config(&active_config, active_palette);
    if let Some(ref f) = initial_app_filter {
        state.filter_query = f.clone();
    }

    let mut list_state = ListState::default();
    let mut fs_cancel = Arc::new(AtomicBool::new(false));
    let mut fs_rx: Option<Receiver<ScanMessage>> = if initial_tab == ViewTab::Files {
        Some(spawn_fs_scan(
            scan_root,
            paths.clone(),
            Arc::clone(&fs_cancel),
        ))
    } else {
        None
    };

    let mut apps_cancel = Arc::new(AtomicBool::new(false));
    let mut apps_rx: Option<Receiver<AppsScanMessage>> = if initial_tab == ViewTab::Apps {
        Some(spawn_apps_scan(
            paths.clone(),
            config.clone(),
            guard.clone(),
            deep,
            Arc::clone(&apps_cancel),
        ))
    } else {
        None
    };

    let mut health_cancel = Arc::new(AtomicBool::new(false));
    let mut health_rx: Option<Receiver<HealthScanMessage>> = None;
    if initial_tab == ViewTab::Health {
        restart_health_scan(
            &mut state,
            &mut health_cancel,
            &mut health_rx,
            paths,
            &active_config,
            guard,
        );
    }

    let mut pending_app = initial_app_filter;
    let mut needs_redraw = true;
    let mut running = true;

    while running {
        if let Some(ref rx) = fs_rx {
            let mut finished = false;
            while let Ok(msg) = rx.try_recv() {
                needs_redraw = true;
                match msg {
                    ScanMessage::Progress(p) => state.fs_progress = p,
                    ScanMessage::Finished(tree) => {
                        state.fs_tree = Some(tree);
                        state.fs_scanning = false;
                        state.clamp_cursor();
                        finished = true;
                    }
                    ScanMessage::Cancelled => {
                        state.fs_scanning = false;
                        state.status_msg = "Scan cancelled.".into();
                        finished = true;
                    }
                    ScanMessage::Error(e) => {
                        state.fs_scanning = false;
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
                        state.clamp_cursor();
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
                    HealthScanMessage::Progress(prog) => {
                        state.health_progress = Some(prog);
                    }
                    HealthScanMessage::Finished(items) => {
                        state.apply_health_scan(items);
                        state.status_msg = format!(
                            "Health scan ready ({} finding{})",
                            state.health_items.len(),
                            if state.health_items.len() == 1 {
                                ""
                            } else {
                                "s"
                            }
                        );
                        finished = true;
                    }
                    HealthScanMessage::Failed(err) => {
                        state.apply_health_scan_error(err);
                        finished = true;
                    }
                    HealthScanMessage::Cancelled => {
                        state.health_scanning = false;
                        state.health_progress = None;
                        state.status_msg = "Health scan cancelled.".into();
                        finished = true;
                    }
                }
            }
            if finished {
                health_rx = None;
            }
        }

        if state.fs_scanning || state.apps_scanning || state.health_scanning {
            state.spinner_tick = state.spinner_tick.wrapping_add(1);
            needs_redraw = true;
        }

        if needs_redraw {
            term.terminal
                .draw(|frame| render::draw(frame, &state, &mut list_state, &active_palette))?;
            needs_redraw = false;
        }

        let poll_wait = if state.fs_scanning || state.apps_scanning || state.health_scanning {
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
                        needs_redraw = true;
                        let stop_drain = should_break_drain(&eff, had_popup, &state);
                        match eff {
                            TuiEffect::None => {}
                            TuiEffect::Quit => {
                                fs_cancel.store(true, Ordering::Relaxed);
                                apps_cancel.store(true, Ordering::Relaxed);
                                health_cancel.store(true, Ordering::Relaxed);
                                running = false;
                                break;
                            }
                            TuiEffect::CancelScan => {
                                fs_cancel.store(true, Ordering::Relaxed);
                                apps_cancel.store(true, Ordering::Relaxed);
                                health_cancel.store(true, Ordering::Relaxed);
                                state.fs_scanning = false;
                                state.apps_scanning = false;
                                state.health_scanning = false;
                                state.health_progress = None;
                                fs_rx = None;
                                apps_rx = None;
                                health_rx = None;
                                state.status_msg = "Scan aborted.".into();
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
                                    deep,
                                    Arc::clone(&apps_cancel),
                                ));
                            }
                            TuiEffect::StartHealthScan => {
                                restart_health_scan(
                                    &mut state,
                                    &mut health_cancel,
                                    &mut health_rx,
                                    paths,
                                    &active_config,
                                    guard,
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
                                let runner = RealCommandRunner::from_paths(paths);
                                let terms = state
                                    .apps
                                    .iter()
                                    .find(|a| a.name == app_name)
                                    .map(|a| ScanQuery::from_packages(&a.name, &a.packages).terms)
                                    .unwrap_or_else(|| vec![app_name.clone()]);
                                let procs = find_running_processes(&terms, &runner);
                                state.open_confirm_purge_app(&app_name, procs);
                            }
                            TuiEffect::ExecuteDelete {
                                targets,
                                label,
                                backup: do_backup,
                            } => {
                                handle_delete_effect(
                                    &mut state, &targets, &label, do_backup, paths, guard,
                                );
                            }
                            TuiEffect::ExecuteHealthSweep {
                                items,
                                backup: do_backup,
                            } => {
                                handle_health_sweep_effect(
                                    &mut term, &mut state, &items, do_backup, paths, guard,
                                )?;
                            }
                            TuiEffect::ExecutePurgeApp {
                                app,
                                backup: do_backup,
                                purge_native,
                                stop_procs,
                                references,
                            } => {
                                handle_purge_app_effect(
                                    &mut term,
                                    &mut state,
                                    &app,
                                    do_backup,
                                    purge_native,
                                    &stop_procs,
                                    &references,
                                    paths,
                                    guard,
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
                                    fs_cancel.store(true, Ordering::Relaxed);
                                    fs_cancel = Arc::new(AtomicBool::new(false));
                                    state.fs_scanning = true;
                                    state.fs_progress = Default::default();
                                    fs_rx = Some(spawn_fs_scan(
                                        state.scan_root.clone(),
                                        paths.clone(),
                                        Arc::clone(&fs_cancel),
                                    ));
                                } else if state.active_tab == ViewTab::Health {
                                    restart_health_scan(
                                        &mut state,
                                        &mut health_cancel,
                                        &mut health_rx,
                                        paths,
                                        &active_config,
                                        guard,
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

fn handle_delete_effect(
    state: &mut TuiState,
    targets: &[PathBuf],
    label: &str,
    do_backup: bool,
    paths: &SystemPaths,
    guard: &SafetyGuard,
) {
    for p in targets {
        if let Err(err) = guard.check_deletable(p) {
            state.popup = Popup::Notice {
                title: "Safety Guardrail Blocked".into(),
                message: err.to_string(),
                is_error: true,
            };
            return;
        }
    }

    let mut backup_note = String::new();
    if do_backup {
        match backup::create_backup_checked(label, targets, paths) {
            Ok(backup::BackupOutcome::Created(arc)) => {
                backup_note = format!(" (backup: {})", paths.display_path(&arc));
            }
            Ok(backup::BackupOutcome::SkippedSelfContained) => {
                backup_note = " (backup skipped: target includes backup dir)".into();
            }
            Err(err) => {
                state.popup = Popup::Notice {
                    title: "Backup Failed".into(),
                    message: format!("Aborted deletion because backup failed: {err}"),
                    is_error: true,
                };
                return;
            }
        }
    }

    let reclaimed = measure_paths_unique(targets, state.size_mode);
    let mut removed = Vec::new();
    for p in targets {
        match guard.safe_remove(p) {
            Ok(()) => removed.push(p.clone()),
            Err(err) => {
                state.remove_deleted_paths(&removed);
                state.popup = Popup::Notice {
                    title: "Deletion Error".into(),
                    message: format!("Failed removing {}: {err}", paths.display_path(p)),
                    is_error: true,
                };
                return;
            }
        }
    }

    state.remove_deleted_paths(&removed);
    state.status_msg = format!(
        "Removed {} item(s), reclaimed {}{}",
        removed.len(),
        format_bytes(reclaimed),
        backup_note
    );
}

#[allow(clippy::too_many_arguments)]
fn handle_purge_app_effect(
    term: &mut TerminalGuard,
    state: &mut TuiState,
    app: &crate::ui::tui::scanner_bg::AppFootprint,
    do_backup: bool,
    purge_native: bool,
    stop_procs: &[RunningProcess],
    references: &[ConfigReference],
    paths: &SystemPaths,
    guard: &SafetyGuard,
) -> Result<()> {
    let mut all_paths: Vec<PathBuf> = app.artifacts.iter().map(|a| a.path.clone()).collect();
    for pkg in &app.packages {
        for sp in &pkg.standalone_paths {
            if !all_paths.contains(sp) {
                all_paths.push(sp.clone());
            }
        }
    }

    for p in &all_paths {
        if let Err(err) = guard.check_deletable(p) {
            state.popup = Popup::Notice {
                title: "Safety Guardrail Blocked".into(),
                message: err.to_string(),
                is_error: true,
            };
            return Ok(());
        }
    }

    let runner = RealCommandRunner::from_paths(paths);
    if !stop_procs.is_empty() {
        let terms = ScanQuery::from_packages(&app.name, &app.packages).terms;
        let stopped = stop_processes(stop_procs, &terms, &runner)?;
        if !stopped.is_empty() {
            std::thread::sleep(Duration::from_millis(150));
        }
    }

    let reclaimed = measure_paths_unique(&all_paths, state.size_mode);

    let mut backup_note = String::new();
    if do_backup && !all_paths.is_empty() {
        match backup::create_backup_checked(&app.name, &all_paths, paths) {
            Ok(backup::BackupOutcome::Created(arc)) => {
                backup_note = format!(" (backup: {})", paths.display_path(&arc));
            }
            Ok(backup::BackupOutcome::SkippedSelfContained) => {
                backup_note = " (backup skipped: target includes backup dir)".into();
            }
            Err(err) => {
                state.popup = Popup::Notice {
                    title: "Backup Failed".into(),
                    message: format!("Aborted purge because backup failed: {err}"),
                    is_error: true,
                };
                return Ok(());
            }
        }
    }

    let mut native_removed = false;
    if purge_native {
        for pkg in &app.packages {
            if pkg.manager == "standalone" {
                native_removed = true;
                continue;
            }
            term.suspend()?;
            let res = uninstall_via_manager(pkg, &runner, guard, false);
            term.resume()?;
            match res {
                Ok(_) => native_removed = true,
                Err(err) => {
                    state.popup = Popup::Notice {
                        title: "Package Removal Failed".into(),
                        message: err.to_string(),
                        is_error: true,
                    };
                    return Ok(());
                }
            }
        }
    }
    if native_removed {
        state.mark_app_packages_uninstalled(&app.name);
    }

    let mut removed = Vec::new();
    for p in &all_paths {
        match guard.safe_remove(p) {
            Ok(()) => removed.push(p.clone()),
            Err(err) => {
                state.remove_deleted_paths(&removed);
                state.popup = Popup::Notice {
                    title: "Purge Error".into(),
                    message: format!("Failed removing {}: {err}", paths.display_path(p)),
                    is_error: true,
                };
                return Ok(());
            }
        }
    }

    if purge_native || !app.packages.iter().any(|p| p.manager != "standalone") {
        state.remove_purged_app(&app.name, &removed);
    } else {
        state.remove_deleted_paths(&removed);
    }

    state.status_msg = format!(
        "Purged '{}', reclaimed {}{}",
        app.name,
        format_bytes(reclaimed),
        backup_note
    );
    if !references.is_empty() {
        let mut lines: Vec<String> = references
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
        if references.len() > 6 {
            lines.push(format!("... and {} more", references.len() - 6));
        }
        state.popup = Popup::Notice {
            title: "Purge Complete — Remaining Config Refs".into(),
            message: lines.join("\n"),
            is_error: false,
        };
    }
    Ok(())
}

fn restart_health_scan(
    state: &mut TuiState,
    health_cancel: &mut Arc<AtomicBool>,
    health_rx: &mut Option<Receiver<HealthScanMessage>>,
    paths: &SystemPaths,
    config: &Config,
    guard: &SafetyGuard,
) {
    health_cancel.store(true, Ordering::Relaxed);
    *health_cancel = Arc::new(AtomicBool::new(false));
    state.health_scanning = true;
    state.health_progress = None;
    *health_rx = Some(spawn_health_scan(
        paths.clone(),
        config.clone(),
        guard.clone(),
        Arc::clone(health_cancel),
    ));
}

fn handle_health_sweep_effect(
    term: &mut TerminalGuard,
    state: &mut TuiState,
    items: &[HealthItem],
    do_backup: bool,
    paths: &SystemPaths,
    guard: &SafetyGuard,
) -> Result<()> {
    let fs_targets: Vec<PathBuf> = items
        .iter()
        .filter_map(|item| match &item.target {
            HealthTarget::Path(p) => Some(p.clone()),
            HealthTarget::Package { .. } => None,
        })
        .collect();

    let mut swept_items: Vec<HealthItem> = Vec::new();
    let mut reclaimed_bytes = 0u64;
    let mut backup_note = String::new();
    let mut sweep_errors = Vec::new();

    if !fs_targets.is_empty() {
        match sweep_filesystem_items(&fs_targets, "health-sweep", do_backup, false, paths, guard) {
            Ok(outcome) => {
                reclaimed_bytes = outcome.reclaimed_bytes;
                if let Some(arc) = outcome.backup_archive {
                    backup_note = format!(" (backup: {})", paths.display_path(&arc));
                } else if outcome.backup_skipped_self {
                    backup_note = " (backup skipped: target includes backup dir)".into();
                }
                if !outcome.skipped_protected_symlinks.is_empty() {
                    backup_note.push_str(&format!(
                        " (skipped backup of {} protected symlink(s))",
                        outcome.skipped_protected_symlinks.len()
                    ));
                }
                for item in items {
                    if let HealthTarget::Path(p) = &item.target
                        && outcome.removed_paths.iter().any(|r| p.starts_with(r))
                    {
                        swept_items.push(item.clone());
                    }
                }
                for (path, err) in outcome.failed_paths {
                    sweep_errors.push(format!("{}: {err}", paths.display_path(&path)));
                }
            }
            Err(err) => {
                state.popup = Popup::Notice {
                    title: "Health Sweep Error".into(),
                    message: err.to_string(),
                    is_error: true,
                };
                return Ok(());
            }
        }
    }

    let has_pkg_targets = items
        .iter()
        .any(|i| matches!(i.target, HealthTarget::Package { .. }));
    let mut removed_pkgs = 0usize;
    if has_pkg_targets {
        let runner = RealCommandRunner::from_paths(paths);
        term.suspend()?;
        let pkg_out = sweep_orphan_packages(items, |manager, name| {
            uninstall_orphan_package(manager, name, &runner, paths, guard, false)
        });
        term.resume()?;

        for item in items {
            if pkg_out.removed_ids.contains(&item.id) {
                swept_items.push(item.clone());
            }
        }
        removed_pkgs = pkg_out.removed_ids.len();
        for (mgr, name, err) in pkg_out.errors {
            sweep_errors.push(format!("{name} ({mgr}): {err}"));
        }
    }

    state.remove_swept_health_items(&swept_items);
    state.status_msg = format!(
        "Swept {} item(s) ({} pkg), reclaimed {}{}",
        swept_items.len(),
        removed_pkgs,
        format_bytes(reclaimed_bytes),
        backup_note
    );

    if !sweep_errors.is_empty() {
        state.popup = Popup::Notice {
            title: "Health Sweep — Partial Errors".into(),
            message: sweep_errors.join("\n"),
            is_error: true,
        };
    }
    Ok(())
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
}
