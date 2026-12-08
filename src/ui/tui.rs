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
use crate::pkgmanager::{RealCommandRunner, find_path_owners, pacman, uninstall_via_manager};
use crate::process::{RunningProcess, find_running_processes, stop_processes};
use crate::safety::SafetyGuard;
use crate::scanner::ScanQuery;
use crate::scanner::references::{ConfigReference, clean_mimeapps_references};
use crate::ui::theme::Palette;
use crate::ui::tui::model::{Popup, SizeMode, TuiEffect, TuiState, ViewTab};
use crate::ui::tui::scanner_bg::{
    AppFootprint, AppsScanMessage, ScanMessage, spawn_apps_scan, spawn_fs_scan,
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
                        state.fs_tree = Some(tree);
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
                for outcome in finished_outcomes {
                    handle_action_outcome(
                        &mut term,
                        &mut state,
                        outcome,
                        paths,
                        guard,
                        &mut action_cancel,
                        &mut action_rx,
                    )?;
                }
            }
        }

        if state.fs_scanning || state.apps_scanning || state.action_running {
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

        let poll_wait = if state.fs_scanning || state.apps_scanning || state.action_running {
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
                                action_cancel.store(true, Ordering::Relaxed);
                                running = false;
                                break;
                            }
                            TuiEffect::CancelScan => {
                                if state.action_running {
                                    action_cancel.store(true, Ordering::Relaxed);
                                    state.status_msg = "Cancelling operation...".into();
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
                                let (terms, pacman_ids) = state
                                    .apps
                                    .iter()
                                    .find(|a| a.name == app_name)
                                    .map(|a| {
                                        let q = ScanQuery::from_packages(&a.name, &a.packages);
                                        let pac: Vec<String> = a
                                            .packages
                                            .iter()
                                            .filter(|p| p.manager == "pacman")
                                            .map(|p| p.canonical_id.clone())
                                            .collect();
                                        (q.terms, pac)
                                    })
                                    .unwrap_or_else(|| (vec![app_name.clone()], Vec::new()));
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
                                state.open_confirm_purge_app_with_deps(
                                    &app_name,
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
                            } => {
                                start_batch_purge_action(
                                    &mut term,
                                    &mut state,
                                    apps,
                                    do_backup,
                                    purge_native,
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
                                    fs_cancel.store(true, Ordering::Relaxed);
                                    fs_cancel = Arc::new(AtomicBool::new(false));
                                    state.pending_fs_target = Some(state.current_dir_path());
                                    state.fs_scanning = true;
                                    state.fs_progress = Default::default();
                                    fs_rx = Some(spawn_fs_scan(
                                        state.scan_root.clone(),
                                        paths.clone(),
                                        Arc::clone(&fs_cancel),
                                    ));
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
        error: Option<(String, String)>,
    },
    BatchRemoveDone {
        purged_apps: Vec<(String, Vec<PathBuf>, bool)>,
        removed_all: Vec<PathBuf>,
        reclaimed: u64,
        backup_count: usize,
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

    let runner = RealCommandRunner::from_paths(paths);
    if !stop_procs.is_empty() {
        let terms = ScanQuery::from_packages(&app.name, &app.packages).terms;
        let stopped = stop_processes(&stop_procs, &terms, &runner)?;
        if !stopped.is_empty() {
            std::thread::sleep(Duration::from_millis(150));
        }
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
        references,
        clean_mimeapps,
        paths,
        guard,
        action_cancel,
        action_rx,
    )
}

#[allow(clippy::too_many_arguments)]
fn continue_purge_after_backup(
    term: &mut TerminalGuard,
    state: &mut TuiState,
    app: AppFootprint,
    all_paths: Vec<PathBuf>,
    reclaimed: u64,
    backup_note: String,
    purge_native: bool,
    references: Vec<ConfigReference>,
    clean_mimeapps: bool,
    paths: &SystemPaths,
    guard: &SafetyGuard,
    action_cancel: &mut Arc<AtomicBool>,
    action_rx: &mut Option<Receiver<ActionMessage>>,
) -> Result<()> {
    let runner = RealCommandRunner::from_paths(paths);
    let mut uninstalled_pkg_bytes = 0u64;
    if purge_native {
        for pkg in &app.packages {
            if pkg.manager == "standalone" {
                continue;
            }
            term.suspend()?;
            let res = uninstall_via_manager(pkg, &runner, guard, false);
            term.resume()?;
            match res {
                Ok(_) => {
                    uninstalled_pkg_bytes =
                        uninstalled_pkg_bytes.saturating_add(pkg.installed_size_bytes);
                    state.mark_package_uninstalled(&app.name, pkg.manager, &pkg.canonical_id);
                }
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
            let _ = tx.send(done_msg(ActionOutcome::PurgeRemoveDone {
                app,
                removed,
                reclaimed,
                uninstalled_pkg_bytes,
                backup_note,
                purge_native,
                references,
                clean_mimeapps,
                error: err_opt.map(|m| ("Purge Error".into(), m)),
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
    app_paths: Vec<Vec<PathBuf>>,
    reclaimed: u64,
    backup_notes: Vec<String>,
    purge_native: bool,
    paths: &SystemPaths,
    guard: &SafetyGuard,
    action_cancel: &mut Arc<AtomicBool>,
    action_rx: &mut Option<Receiver<ActionMessage>>,
) -> Result<()> {
    let runner = RealCommandRunner::from_paths(paths);
    let mut uninstalled_bytes = 0u64;
    if purge_native {
        for app in &apps {
            for pkg in &app.packages {
                if pkg.manager == "standalone" {
                    continue;
                }
                term.suspend()?;
                let res = uninstall_via_manager(pkg, &runner, guard, false);
                term.resume()?;
                match res {
                    Ok(_) => {
                        uninstalled_bytes =
                            uninstalled_bytes.saturating_add(pkg.installed_size_bytes);
                        state.mark_package_uninstalled(&app.name, pkg.manager, &pkg.canonical_id);
                    }
                    Err(err) => {
                        state.popup = Popup::Notice {
                            title: "Package Removal Failed".into(),
                            message: format!("{}: {err}", app.name),
                            is_error: true,
                        };
                        return Ok(());
                    }
                }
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
            let mut removed_all = Vec::new();
            for (app, targets) in apps.into_iter().zip(app_paths) {
                if cancel.load(Ordering::Relaxed) {
                    let _ = tx.send(done_msg(ActionOutcome::BatchRemoveDone {
                        purged_apps,
                        removed_all,
                        reclaimed: reclaimed.saturating_add(uninstalled_bytes),
                        backup_count,
                        error: Some(("Cancelled".into(), "Batch purge cancelled.".into())),
                    }));
                    return;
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
                let full_purge =
                    purge_native || !app.packages.iter().any(|p| p.manager != "standalone");
                let had_err = err_opt.is_some();
                purged_apps.push((app.name, removed, full_purge && !had_err));
                if let Some(msg) = err_opt {
                    let _ = tx.send(done_msg(ActionOutcome::BatchRemoveDone {
                        purged_apps,
                        removed_all,
                        reclaimed: reclaimed.saturating_add(uninstalled_bytes),
                        backup_count,
                        error: Some(("Batch Purge Error".into(), msg)),
                    }));
                    return;
                }
            }
            let _ = tx.send(done_msg(ActionOutcome::BatchRemoveDone {
                purged_apps,
                removed_all,
                reclaimed: reclaimed.saturating_add(uninstalled_bytes),
                backup_count,
                error: None,
            }));
        },
    );
    Ok(())
}

fn handle_action_outcome(
    term: &mut TerminalGuard,
    state: &mut TuiState,
    outcome: ActionOutcome,
    paths: &SystemPaths,
    guard: &SafetyGuard,
    action_cancel: &mut Arc<AtomicBool>,
    action_rx: &mut Option<Receiver<ActionMessage>>,
) -> Result<()> {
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
            references,
            clean_mimeapps,
            error,
        } => {
            if let Some((title, msg)) = error {
                state.remove_deleted_paths(&removed);
                state.popup = Popup::Notice {
                    title,
                    message: msg,
                    is_error: true,
                };
                return Ok(());
            }
            let has_non_standalone = app.packages.iter().any(|p| p.manager != "standalone");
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
            let mut remaining_refs = references;
            if clean_mimeapps {
                let mimeapps_path = paths.config_dir.join("mimeapps.list");
                let scan_query = ScanQuery::from_packages(&app.name, &app.packages);
                match clean_mimeapps_references(&mimeapps_path, &scan_query, guard) {
                    Ok(cnt) if cnt > 0 => {
                        remaining_refs.retain(|r| !r.is_mimeapps);
                        state
                            .status_msg
                            .push_str(&format!(" ({cnt} mimeapps cleaned)"));
                    }
                    Ok(_) => {}
                    Err(err) => {
                        state.popup = Popup::Notice {
                            title: "Mimeapps Cleanup Error".into(),
                            message: err.to_string(),
                            is_error: true,
                        };
                        return Ok(());
                    }
                }
            }
            if !remaining_refs.is_empty() {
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
        }
        ActionOutcome::BatchBackupReady {
            apps,
            app_paths,
            reclaimed,
            backup_notes,
            purge_native,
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
            if let Some((title, msg)) = error {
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
            }
        }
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
}
