use crossterm::event::{KeyCode, KeyEvent};

use super::super::{Popup, TuiEffect, TuiState};

impl TuiState {
    pub(super) fn handle_purge_popup_key(&mut self, key: KeyEvent) -> Option<TuiEffect> {
        match &mut self.popup {
            Popup::ConfirmPurgeApp {
                app,
                confirm_yes,
                purge_native,
                running_procs,
                stop_running,
                references,
                clean_mimeapps,
                scroll,
                ..
            } => Some(match key.code {
                KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('q') => {
                    self.popup = Popup::None;
                    TuiEffect::None
                }
                KeyCode::Up | KeyCode::PageUp => {
                    *scroll = scroll.saturating_sub(1);
                    TuiEffect::None
                }
                KeyCode::Down | KeyCode::Char('j') | KeyCode::PageDown => {
                    let max_scroll = app.artifacts.len().saturating_sub(4);
                    if *scroll < max_scroll {
                        *scroll += 1;
                    }
                    TuiEffect::None
                }
                KeyCode::Char('b') | KeyCode::Char('B') => {
                    self.auto_backup = !self.auto_backup;
                    TuiEffect::None
                }
                KeyCode::Char('m') | KeyCode::Char('M') => {
                    if app.packages.iter().any(|p| p.manager != "standalone") {
                        *purge_native = !*purge_native;
                    }
                    TuiEffect::None
                }
                KeyCode::Char('k') | KeyCode::Char('K') => {
                    if !running_procs.is_empty() {
                        *stop_running = !*stop_running;
                    }
                    TuiEffect::None
                }
                KeyCode::Char('r') | KeyCode::Char('R') => {
                    if references.iter().any(|r| r.is_mimeapps) {
                        *clean_mimeapps = !*clean_mimeapps;
                    }
                    TuiEffect::None
                }
                KeyCode::Left
                | KeyCode::Right
                | KeyCode::Tab
                | KeyCode::Char('h')
                | KeyCode::Char('l') => {
                    *confirm_yes = !*confirm_yes;
                    TuiEffect::None
                }
                KeyCode::Char('y') | KeyCode::Enter => {
                    if key.code == KeyCode::Enter && !*confirm_yes {
                        self.popup = Popup::None;
                        return Some(TuiEffect::None);
                    }
                    let eff = TuiEffect::ExecutePurgeApp {
                        app: app.clone(),
                        backup: self.auto_backup,
                        purge_native: *purge_native,
                        stop_procs: if *stop_running {
                            running_procs.clone()
                        } else {
                            Vec::new()
                        },
                        references: references.clone(),
                        clean_mimeapps: *clean_mimeapps,
                    };
                    self.popup = Popup::None;
                    eff
                }
                _ => TuiEffect::None,
            }),
            Popup::ConfirmPurgeBatch {
                apps,
                confirm_yes,
                purge_native,
                running_procs,
                stop_running,
                references,
                clean_mimeapps,
                scroll,
                ..
            } => Some(match key.code {
                KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('q') => {
                    self.popup = Popup::None;
                    TuiEffect::None
                }
                KeyCode::Up | KeyCode::PageUp => {
                    *scroll = scroll.saturating_sub(1);
                    TuiEffect::None
                }
                KeyCode::Down | KeyCode::Char('j') | KeyCode::PageDown => {
                    let max_scroll = apps.len().saturating_sub(5);
                    if *scroll < max_scroll {
                        *scroll += 1;
                    }
                    TuiEffect::None
                }
                KeyCode::Char('b') | KeyCode::Char('B') => {
                    self.auto_backup = !self.auto_backup;
                    TuiEffect::None
                }
                KeyCode::Char('m') | KeyCode::Char('M') => {
                    if apps
                        .iter()
                        .any(|a| a.packages.iter().any(|p| p.manager != "standalone"))
                    {
                        *purge_native = !*purge_native;
                    }
                    TuiEffect::None
                }
                KeyCode::Char('k') | KeyCode::Char('K') => {
                    if !running_procs.is_empty() {
                        *stop_running = !*stop_running;
                    }
                    TuiEffect::None
                }
                KeyCode::Char('r') | KeyCode::Char('R') => {
                    if references.iter().any(|r| r.is_mimeapps) {
                        *clean_mimeapps = !*clean_mimeapps;
                    }
                    TuiEffect::None
                }
                KeyCode::Left
                | KeyCode::Right
                | KeyCode::Tab
                | KeyCode::Char('h')
                | KeyCode::Char('l') => {
                    *confirm_yes = !*confirm_yes;
                    TuiEffect::None
                }
                KeyCode::Char('y') | KeyCode::Enter => {
                    if key.code == KeyCode::Enter && !*confirm_yes {
                        self.popup = Popup::None;
                        return Some(TuiEffect::None);
                    }
                    let eff = TuiEffect::ExecutePurgeBatch {
                        apps: apps.clone(),
                        backup: self.auto_backup,
                        purge_native: *purge_native,
                        stop_procs: if *stop_running {
                            running_procs.clone()
                        } else {
                            Vec::new()
                        },
                        references: references.clone(),
                        clean_mimeapps: *clean_mimeapps,
                    };
                    self.popup = Popup::None;
                    eff
                }
                _ => TuiEffect::None,
            }),
            _ => None,
        }
    }
}
