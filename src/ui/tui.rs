mod actions;
mod channels;
mod effects;
pub mod model;
pub mod render;
pub mod scanner_bg;
mod terminal;

use crossterm::event::{self, Event};
use ratatui::widgets::ListState;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use crate::config::Config;
use crate::error::Result;
use crate::paths::SystemPaths;
use crate::safety::SafetyGuard;
use crate::ui::theme::Palette;
use crate::ui::tui::model::{Popup, TuiState, ViewTab};
use channels::TuiChannels;
use effects::dispatch_effect;
use terminal::{TerminalGuard, initial_fs_scan_root, should_break_drain, should_process_key};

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
    let mut channels = TuiChannels::start(
        fs_scan_root,
        initial_tab,
        initial_app_filter,
        state.deep_scan,
        paths,
        &active_config,
        guard,
    );

    let mut needs_redraw = true;
    let mut running = true;
    let mut search_blink_at = Instant::now();

    while running {
        if channels.poll_all(&mut term, &mut state, paths, guard)? {
            needs_redraw = true;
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
                        dispatch_effect(
                            eff,
                            &mut term,
                            &mut state,
                            &mut channels,
                            &mut active_config,
                            &mut active_palette,
                            paths,
                            guard,
                            &mut running,
                        )?;
                        if !running || stop_drain {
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
