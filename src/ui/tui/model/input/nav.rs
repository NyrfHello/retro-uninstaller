use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use super::super::{
    DisplayRow, SavedFsContext, SortField, SortOrder, ToolScreen, TuiEffect, TuiState, ViewTab,
};

impl TuiState {
    pub(super) fn clear_filter(&mut self) {
        self.filter_query.clear();
        self.filter_active = false;
        self.filter_deep = false;
    }

    pub(super) fn handle_filter_key(&mut self, key: KeyEvent) -> TuiEffect {
        self.search_cursor_on = true;
        let page = self.page_size.max(1);
        match key.code {
            KeyCode::Esc => {
                self.clear_filter();
                self.clamp_cursor();
            }
            KeyCode::Enter => {
                self.filter_active = false;
                self.clamp_cursor();
            }
            KeyCode::Backspace => {
                self.filter_query.pop();
                self.clamp_cursor();
            }
            KeyCode::Up => {
                self.cursor = self.cursor.saturating_sub(1);
            }
            KeyCode::Down => {
                let row_count = self.visible_row_count();
                if row_count > 0 && self.cursor + 1 < row_count {
                    self.cursor += 1;
                }
            }
            KeyCode::PageUp => {
                self.cursor = self.cursor.saturating_sub(page);
            }
            KeyCode::PageDown => {
                let row_count = self.visible_row_count();
                if row_count > 0 {
                    self.cursor = (self.cursor + page).min(row_count - 1);
                }
            }
            KeyCode::Char('f') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                if self.deep_find_supported() {
                    self.filter_deep = !self.filter_deep;
                    self.clamp_cursor();
                }
            }
            KeyCode::Char('w') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                while self.filter_query.ends_with(char::is_whitespace) {
                    self.filter_query.pop();
                }
                while self
                    .filter_query
                    .chars()
                    .next_back()
                    .is_some_and(|c| !c.is_whitespace())
                {
                    self.filter_query.pop();
                }
                self.clamp_cursor();
            }
            KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.filter_query.clear();
                self.clamp_cursor();
            }
            KeyCode::Char(ch)
                if !key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                self.filter_query.push(ch);
                self.clamp_cursor();
            }
            _ => {}
        }
        TuiEffect::None
    }

    pub fn open_tool_screen(&mut self, screen: ToolScreen) -> TuiEffect {
        self.clear_filter();
        if self.active_screen == Some(screen) {
            return self.close_tool_screen();
        }
        if self.active_screen.is_none() {
            self.browser_cursor_saved = self.cursor;
        }
        self.active_screen = Some(screen);
        self.cursor = 0;
        self.clamp_cursor();
        match screen {
            ToolScreen::Health => {
                if !self.health_loaded && !self.health_scanning {
                    self.health_scanning = true;
                    TuiEffect::StartHealthScan
                } else {
                    TuiEffect::None
                }
            }
            ToolScreen::Restore => TuiEffect::LoadBackups,
            ToolScreen::Trash => TuiEffect::LoadTrash,
        }
    }

    pub fn close_tool_screen(&mut self) -> TuiEffect {
        self.clear_filter();
        self.active_screen = None;
        self.cursor = self.browser_cursor_saved;
        self.clamp_cursor();
        TuiEffect::None
    }

    pub(super) fn toggle_tab(&mut self) -> TuiEffect {
        let returning_from_artifact = self.apps_return_root.take().is_some();
        self.marked.clear();
        self.marked_apps.clear();
        self.clear_filter();
        match self.active_tab {
            ViewTab::Files => {
                self.files_cursor_saved = self.cursor;
                self.active_tab = ViewTab::Apps;
                self.cursor = if self.selected_app_name.is_some() {
                    self.apps_artifact_cursor_saved
                } else {
                    self.apps_cursor_saved
                };
                self.clamp_cursor();
                if !self.apps_loaded && !self.apps_scanning {
                    self.apps_scanning = true;
                    return TuiEffect::StartAppsScan;
                }
                if returning_from_artifact && self.saved_fs_context.is_some() {
                    return self.restore_saved_fs_context();
                }
            }
            ViewTab::Apps => {
                if self.selected_app_name.is_some() {
                    self.apps_artifact_cursor_saved = self.cursor;
                } else {
                    self.apps_cursor_saved = self.cursor;
                }
                self.active_tab = ViewTab::Files;
                let restore_eff = if self.saved_fs_context.is_some() {
                    self.restore_saved_fs_context()
                } else {
                    TuiEffect::None
                };
                self.cursor = self.files_cursor_saved;
                self.clamp_cursor();
                if !matches!(restore_eff, TuiEffect::None) {
                    return restore_eff;
                }
                if self.fs_tree.is_none() && !self.fs_scanning {
                    self.fs_scanning = true;
                    return TuiEffect::StartFsScan(self.scan_root.clone());
                }
            }
        }
        TuiEffect::None
    }

    pub(super) fn toggle_sort(&mut self, field: SortField, default_order: SortOrder) {
        if self.sort_field == field {
            self.sort_order = self.sort_order.flipped();
        } else {
            self.sort_field = field;
            self.sort_order = default_order;
        }
        self.clamp_cursor();
    }

    pub(super) fn enter_selected(&mut self, rows: &[DisplayRow]) -> TuiEffect {
        let Some(row) = rows.get(self.cursor) else {
            return TuiEffect::None;
        };
        match row {
            DisplayRow::Parent => self.go_up(),
            DisplayRow::FsChild { path, is_dir, .. } => {
                if *is_dir {
                    let cur_dir = self.current_dir_path();
                    if path.parent() == Some(cur_dir.as_path()) {
                        self.fs_cursor_history.push(self.cursor);
                        self.fs_trail.push(path.clone());
                        self.clear_filter();
                        self.cursor = 0;
                    } else {
                        let target_path = path.clone();
                        self.clear_filter();
                        self.navigate_to_fs_path(&target_path);
                    }
                } else if let Some(parent) = path.parent()
                    && parent != self.current_dir_path().as_path()
                {
                    let file_path = path.clone();
                    let parent_buf = parent.to_path_buf();
                    self.clear_filter();
                    if self.navigate_to_fs_path(&parent_buf) {
                        self.select_fs_item(&file_path);
                    }
                }
                TuiEffect::None
            }
            DisplayRow::App { name, .. } => {
                self.apps_cursor_saved = self.cursor;
                self.selected_app_name = Some(name.clone());
                self.marked.clear();
                self.clear_filter();
                self.cursor = 0;
                TuiEffect::None
            }
            DisplayRow::AppArtifact { path, .. } => {
                if path.is_dir() {
                    self.apps_artifact_cursor_saved = self.cursor;
                    self.apps_return_root = Some(path.clone());
                    self.active_tab = ViewTab::Files;
                    self.marked.clear();
                    self.clear_filter();
                    self.cursor = 0;
                    if self.fs_tree.is_some() && self.navigate_to_fs_path(path) {
                        return TuiEffect::None;
                    }
                    if self.fs_scanning && path.starts_with(&self.scan_root) {
                        self.pending_fs_target = Some(path.clone());
                        return TuiEffect::None;
                    }
                    if self.saved_fs_context.is_none() {
                        self.saved_fs_context = Some(SavedFsContext {
                            scan_root: self.scan_root.clone(),
                            fs_tree: self.fs_tree.take(),
                            fs_trail: std::mem::take(&mut self.fs_trail),
                            fs_cursor_history: std::mem::take(&mut self.fs_cursor_history),
                            files_cursor_saved: self.files_cursor_saved,
                        });
                    } else {
                        self.fs_tree = None;
                        self.fs_trail.clear();
                        self.fs_cursor_history.clear();
                    }
                    self.scan_root = path.clone();
                    self.pending_fs_target = None;
                    self.fs_scanning = true;
                    return TuiEffect::StartFsScan(path.clone());
                }
                TuiEffect::None
            }
            DisplayRow::TrashEntry { .. } => {
                self.prepare_restore_trash();
                TuiEffect::None
            }
            DisplayRow::BackupEntry { .. } => self.prepare_restore_backup(),
            DisplayRow::HealthItem { entry, .. } => {
                self.open_health_entry_info(entry);
                TuiEffect::None
            }
        }
    }

    pub(super) fn go_up(&mut self) -> TuiEffect {
        self.clear_filter();
        match self.active_tab {
            ViewTab::Files => {
                if let Some(ref ret) = self.apps_return_root
                    && ret == &self.current_dir_path()
                {
                    self.apps_return_root = None;
                    self.active_tab = ViewTab::Apps;
                    self.marked.clear();
                    let restore_eff = self.restore_saved_fs_context();
                    self.cursor = self.apps_artifact_cursor_saved;
                    self.clamp_cursor();
                    return restore_eff;
                }
                if self.fs_trail.pop().is_some() {
                    self.cursor = self.fs_cursor_history.pop().unwrap_or(0);
                    self.clamp_cursor();
                }
            }
            ViewTab::Apps => {
                if self.selected_app_name.take().is_some() {
                    self.marked.clear();
                    self.cursor = self.apps_cursor_saved;
                    self.clamp_cursor();
                }
            }
        }
        TuiEffect::None
    }

    pub(super) fn refresh_current(&mut self) -> TuiEffect {
        if let Some(screen) = self.active_screen {
            return match screen {
                ToolScreen::Health => {
                    self.health_scanning = true;
                    TuiEffect::StartHealthScan
                }
                ToolScreen::Restore => TuiEffect::LoadBackups,
                ToolScreen::Trash => TuiEffect::LoadTrash,
            };
        }
        match self.active_tab {
            ViewTab::Files => {
                let cur = self.current_dir_path();
                self.pending_fs_target = Some(cur);
                self.fs_scanning = true;
                TuiEffect::StartFsScan(self.scan_root.clone())
            }
            ViewTab::Apps => {
                self.apps_scanning = true;
                TuiEffect::StartAppsScan
            }
        }
    }
}
