use crossterm::event::KeyEventKind;
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use std::io::{Stdout, stdout};
use std::path::{Path, PathBuf};
use std::sync::Once;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::error::Result;
use crate::ui::tui::model::{Popup, TuiEffect, TuiState};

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

pub(in crate::ui::tui) struct TerminalGuard {
    pub(super) terminal: Terminal<CrosstermBackend<Stdout>>,
    raw_active: bool,
}

impl TerminalGuard {
    pub(super) fn enter() -> Result<Self> {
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

    pub(in crate::ui::tui) fn suspend(&mut self) -> Result<()> {
        if self.raw_active {
            let _ = self.terminal.show_cursor();
            execute!(self.terminal.backend_mut(), LeaveAlternateScreen)?;
            disable_raw_mode()?;
            self.raw_active = false;
            RAW_PANIC_GUARD.store(false, Ordering::SeqCst);
        }
        Ok(())
    }

    pub(in crate::ui::tui) fn resume(&mut self) -> Result<()> {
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

pub(super) fn initial_fs_scan_root(start_dir: &Path) -> PathBuf {
    if ["/mnt", "/media", "/run/media"]
        .iter()
        .any(|m| start_dir.starts_with(m))
    {
        start_dir.to_path_buf()
    } else {
        PathBuf::from("/")
    }
}

pub(super) fn should_process_key(kind: KeyEventKind) -> bool {
    matches!(kind, KeyEventKind::Press | KeyEventKind::Repeat)
}

pub(super) fn should_break_drain(eff: &TuiEffect, had_popup: bool, state: &TuiState) -> bool {
    !matches!(eff, TuiEffect::None) || had_popup != !matches!(state.popup, Popup::None)
}
