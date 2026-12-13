use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use super::*;
use crate::safety::SafetyGuard;

impl TuiState {
    pub fn handle_key(&mut self, key: KeyEvent, guard: &SafetyGuard) -> TuiEffect {
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            return TuiEffect::Quit;
        }

        if self.action_running {
            return match key.code {
                KeyCode::Esc => TuiEffect::CancelScan,
                KeyCode::Char('q') => TuiEffect::Quit,
                _ => TuiEffect::None,
            };
        }

        let active_tab_scanning = match self.active_screen {
            Some(ToolScreen::Health) => self.health_scanning,
            Some(_) => false,
            None => match self.active_tab {
                ViewTab::Files => self.fs_scanning,
                ViewTab::Apps => self.apps_scanning,
            },
        };
        if active_tab_scanning {
            return match key.code {
                KeyCode::Esc => {
                    if self.active_screen == Some(ToolScreen::Health) {
                        self.health_scanning = false;
                        self.close_tool_screen();
                    }
                    TuiEffect::CancelScan
                }
                KeyCode::Char('q') => TuiEffect::Quit,
                _ => TuiEffect::None,
            };
        }

        if !matches!(self.popup, Popup::None) {
            return self.handle_popup_key(key);
        }

        if self.filter_active {
            return self.handle_filter_key(key);
        }

        let page = self.page_size.max(1);
        if key.modifiers.contains(KeyModifiers::CONTROL) {
            return match key.code {
                KeyCode::Char('u') => {
                    self.cursor = self.cursor.saturating_sub(page);
                    TuiEffect::None
                }
                KeyCode::Char('d') => {
                    let row_count = self.visible_row_count();
                    if row_count > 0 {
                        self.cursor = (self.cursor + page).min(row_count - 1);
                    }
                    TuiEffect::None
                }
                KeyCode::Char('f') => {
                    if self.deep_find_supported() {
                        if !self.filter_active && self.filter_query.is_empty() && !self.filter_deep
                        {
                            self.filter_active = true;
                            self.filter_deep = true;
                            self.search_cursor_on = true;
                        } else {
                            self.filter_deep = !self.filter_deep;
                        }
                        self.clamp_cursor();
                    } else {
                        self.filter_active = true;
                        self.filter_deep = false;
                        self.search_cursor_on = true;
                        if self.active_screen.is_none() {
                            self.clamp_cursor();
                        }
                    }
                    TuiEffect::None
                }
                KeyCode::Char('h') => self.open_tool_screen(ToolScreen::Health),
                KeyCode::Char('r') => self.open_tool_screen(ToolScreen::Restore),
                KeyCode::Char('t') => self.open_tool_screen(ToolScreen::Trash),
                _ => TuiEffect::None,
            };
        }

        match key.code {
            KeyCode::Char('q') => TuiEffect::Quit,
            KeyCode::Char('?') => {
                self.popup = Popup::Help;
                TuiEffect::None
            }
            KeyCode::Tab | KeyCode::Char('u') => {
                if self.active_screen.is_some() {
                    self.close_tool_screen()
                } else {
                    self.toggle_tab()
                }
            }
            KeyCode::Up | KeyCode::Char('k') => {
                self.cursor = self.cursor.saturating_sub(1);
                TuiEffect::None
            }
            KeyCode::Down | KeyCode::Char('j') => {
                let row_count = self.visible_row_count();
                if row_count > 0 && self.cursor + 1 < row_count {
                    self.cursor += 1;
                }
                TuiEffect::None
            }
            KeyCode::PageUp => {
                self.cursor = self.cursor.saturating_sub(page);
                TuiEffect::None
            }
            KeyCode::PageDown => {
                let row_count = self.visible_row_count();
                if row_count > 0 {
                    self.cursor = (self.cursor + page).min(row_count - 1);
                }
                TuiEffect::None
            }
            KeyCode::Home | KeyCode::Char('^') => {
                self.cursor = 0;
                TuiEffect::None
            }
            KeyCode::End | KeyCode::Char('G') => {
                let row_count = self.visible_row_count();
                if row_count > 0 {
                    self.cursor = row_count - 1;
                }
                TuiEffect::None
            }
            KeyCode::Enter | KeyCode::Right | KeyCode::Char('l') => {
                let rows = self.visible_rows();
                self.enter_selected(&rows, guard)
            }
            KeyCode::Left | KeyCode::Char('h') | KeyCode::Backspace | KeyCode::Char('<') => {
                if self.active_screen.is_none() {
                    self.go_up()
                } else {
                    TuiEffect::None
                }
            }
            KeyCode::Esc => {
                if !self.filter_query.is_empty() || self.filter_deep {
                    self.clear_filter();
                    self.clamp_cursor();
                    TuiEffect::None
                } else if self.active_screen.is_some() {
                    self.close_tool_screen()
                } else {
                    self.go_up()
                }
            }
            KeyCode::Char('~') => {
                if self.active_screen.is_some() {
                    return TuiEffect::None;
                }
                self.apps_return_root = None;
                self.active_tab = ViewTab::Files;
                self.marked.clear();
                self.clear_filter();
                self.cursor = 0;
                let home = self.paths.home.clone();
                if self.navigate_to_fs_path(&home) {
                    return TuiEffect::None;
                }
                if self.fs_scanning && home.starts_with(&self.scan_root) {
                    self.pending_fs_target = Some(home);
                    return TuiEffect::None;
                }
                self.fs_trail.clear();
                self.fs_cursor_history.clear();
                self.scan_root = home.clone();
                self.pending_fs_target = Some(home);
                self.fs_scanning = true;
                TuiEffect::StartFsScan(self.scan_root.clone())
            }
            KeyCode::Char('f') | KeyCode::Char('/') => {
                self.filter_active = true;
                self.search_cursor_on = true;
                TuiEffect::None
            }
            KeyCode::Char('s') => {
                self.toggle_sort(SortField::Size, SortOrder::Desc);
                TuiEffect::None
            }
            KeyCode::Char('n') => {
                self.toggle_sort(SortField::Name, SortOrder::Asc);
                TuiEffect::None
            }
            KeyCode::Char('C') => {
                self.toggle_sort(SortField::Items, SortOrder::Desc);
                TuiEffect::None
            }
            KeyCode::Char('M') => {
                self.toggle_sort(SortField::Mtime, SortOrder::Desc);
                TuiEffect::None
            }
            KeyCode::Char('t') => {
                self.dirs_first = !self.dirs_first;
                self.clamp_cursor();
                TuiEffect::None
            }
            KeyCode::Char('a') => {
                self.size_mode = match self.size_mode {
                    SizeMode::DiskUsage => SizeMode::Apparent,
                    SizeMode::Apparent => SizeMode::DiskUsage,
                };
                self.clamp_cursor();
                TuiEffect::None
            }
            KeyCode::Char('c') => {
                self.show_counts = !self.show_counts;
                TuiEffect::None
            }
            KeyCode::Char('m') => {
                self.show_mtime = !self.show_mtime;
                TuiEffect::None
            }
            KeyCode::Char('g') => {
                self.graph_mode = match self.graph_mode {
                    GraphMode::Both => GraphMode::Bar,
                    GraphMode::Bar => GraphMode::Percent,
                    GraphMode::Percent => GraphMode::None,
                    GraphMode::None => GraphMode::Both,
                };
                TuiEffect::None
            }
            KeyCode::Char('e') => {
                self.show_hidden = !self.show_hidden;
                self.clamp_cursor();
                TuiEffect::None
            }
            KeyCode::Char('B') => {
                self.auto_backup = !self.auto_backup;
                self.status_msg = format!(
                    "Auto-backup {}",
                    if self.auto_backup { "ON" } else { "OFF" }
                );
                TuiEffect::None
            }
            KeyCode::Char(' ') => {
                let rows = self.visible_rows();
                let row_count = rows.len();
                if let Some(row) = rows.get(self.cursor) {
                    let mut toggled = false;
                    match row {
                        DisplayRow::FsChild { path, .. } | DisplayRow::AppArtifact { path, .. } => {
                            if !self.marked.remove(path) {
                                self.marked.insert(path.clone());
                            }
                            toggled = true;
                        }
                        DisplayRow::App { name, .. } => {
                            if !self.marked_apps.remove(name) {
                                self.marked_apps.insert(name.clone());
                            }
                            toggled = true;
                        }
                        DisplayRow::TrashEntry { id, .. } => {
                            if !self.marked_trash.remove(id) {
                                self.marked_trash.insert(id.clone());
                            }
                            toggled = true;
                        }
                        DisplayRow::BackupEntry { summary, .. } => {
                            if !self.marked_backups.remove(&summary.archive_path) {
                                self.marked_backups.insert(summary.archive_path.clone());
                            }
                            toggled = true;
                        }
                        DisplayRow::HealthItem { entry, .. } => {
                            if !self.marked_health.remove(&entry.id) {
                                self.marked_health.insert(entry.id.clone());
                            }
                            toggled = true;
                        }
                        DisplayRow::Parent => {}
                    }
                    if toggled && self.cursor + 1 < row_count {
                        self.cursor += 1;
                    }
                }
                TuiEffect::None
            }
            KeyCode::Char('i') => {
                let rows = self.visible_rows();
                self.open_info(&rows, guard)
            }
            KeyCode::Char('d') => {
                let rows = self.visible_rows();
                self.prepare_delete(&rows, guard)
            }
            KeyCode::Char('x') => {
                if self.active_screen.is_none() {
                    let rows = self.visible_rows();
                    self.prepare_trash(&rows, guard)
                } else {
                    TuiEffect::None
                }
            }
            KeyCode::Char('E') => {
                if self.active_screen == Some(ToolScreen::Trash) && !self.trash_items.is_empty() {
                    let total_bytes = self.trash_items.iter().map(|i| i.size_bytes).sum();
                    self.popup = Popup::ConfirmEmptyTrash {
                        count: self.trash_items.len(),
                        total_bytes,
                        confirm_yes: false,
                    };
                }
                TuiEffect::None
            }
            KeyCode::Char('R') => {
                match self.active_screen {
                    Some(ToolScreen::Trash) => self.prepare_restore_trash(),
                    Some(ToolScreen::Restore) => self.prepare_restore_backup(guard),
                    _ => {}
                }
                TuiEffect::None
            }
            KeyCode::Char('P') => {
                if self.active_screen == Some(ToolScreen::Restore) {
                    self.prepare_prune_backups();
                }
                TuiEffect::None
            }
            KeyCode::Char('T') => {
                if self.active_screen.is_none() {
                    self.prepare_trim_cache(guard);
                }
                TuiEffect::None
            }
            KeyCode::Char('p') => {
                if self.active_screen.is_none() {
                    let rows = self.visible_rows();
                    self.prepare_purge_app(&rows)
                } else {
                    TuiEffect::None
                }
            }
            KeyCode::Char('r') => self.refresh_current(),
            KeyCode::Char('b') => {
                if self.active_screen.is_none() {
                    TuiEffect::SpawnShell(self.current_dir_path())
                } else {
                    TuiEffect::None
                }
            }
            KeyCode::Char('z') => {
                self.popup = Popup::Settings { cursor: 0 };
                TuiEffect::None
            }
            _ => TuiEffect::None,
        }
    }

    pub(super) fn handle_popup_key(&mut self, key: KeyEvent) -> TuiEffect {
        let settings_action = match &mut self.popup {
            Popup::Settings { cursor } => match key.code {
                KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('z') => {
                    self.popup = Popup::None;
                    return TuiEffect::None;
                }
                KeyCode::Up | KeyCode::Char('k') => {
                    *cursor = if *cursor == 0 {
                        SETTING_ITEMS.len() - 1
                    } else {
                        *cursor - 1
                    };
                    return TuiEffect::None;
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    *cursor = (*cursor + 1) % SETTING_ITEMS.len();
                    return TuiEffect::None;
                }
                KeyCode::Char('w') => return self.save_config_effect(),
                KeyCode::Enter | KeyCode::Char(' ') | KeyCode::Right | KeyCode::Char('l') => {
                    Some((SETTING_ITEMS[*cursor], true))
                }
                KeyCode::Left | KeyCode::Char('h') => Some((SETTING_ITEMS[*cursor], false)),
                _ => return TuiEffect::None,
            },
            _ => None,
        };
        if let Some((item, forward)) = settings_action {
            return self.apply_setting_step(item, forward);
        }

        match &mut self.popup {
            Popup::None | Popup::Settings { .. } => TuiEffect::None,
            Popup::Help | Popup::Info(_) | Popup::Notice { .. } => {
                if matches!(
                    key.code,
                    KeyCode::Esc
                        | KeyCode::Enter
                        | KeyCode::Char('q')
                        | KeyCode::Char('?')
                        | KeyCode::Char('i')
                ) {
                    self.popup = Popup::None;
                }
                TuiEffect::None
            }
            Popup::ConfirmDelete {
                title,
                targets,
                confirm_yes,
                scroll,
                ..
            } => match key.code {
                KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('q') => {
                    self.popup = Popup::None;
                    TuiEffect::None
                }
                KeyCode::Up | KeyCode::Char('k') => {
                    *scroll = scroll.saturating_sub(1);
                    TuiEffect::None
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    let max_scroll = targets.len().saturating_sub(5);
                    if *scroll < max_scroll {
                        *scroll += 1;
                    }
                    TuiEffect::None
                }
                KeyCode::Char('b') | KeyCode::Char('B') => {
                    self.auto_backup = !self.auto_backup;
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
                        return TuiEffect::None;
                    }
                    let eff = TuiEffect::ExecuteDelete {
                        targets: targets.clone(),
                        label: title.clone(),
                        backup: self.auto_backup,
                    };
                    self.popup = Popup::None;
                    eff
                }
                _ => TuiEffect::None,
            },
            Popup::ConfirmTrash {
                title,
                targets,
                confirm_yes,
                scroll,
                ..
            } => match handle_simple_confirm_key(key.code, confirm_yes, scroll, targets.len(), 5) {
                ConfirmAction::Close => {
                    self.popup = Popup::None;
                    TuiEffect::None
                }
                ConfirmAction::Confirm => {
                    let eff = TuiEffect::ExecuteTrash {
                        targets: targets.clone(),
                        label: title.clone(),
                    };
                    self.popup = Popup::None;
                    eff
                }
                ConfirmAction::Continue => TuiEffect::None,
            },
            Popup::ConfirmRestoreTrash {
                items,
                confirm_yes,
                scroll,
            } => match handle_simple_confirm_key(key.code, confirm_yes, scroll, items.len(), 5) {
                ConfirmAction::Close => {
                    self.popup = Popup::None;
                    TuiEffect::None
                }
                ConfirmAction::Confirm => {
                    let eff = TuiEffect::ExecuteTrashRestore {
                        items: items.clone(),
                    };
                    self.popup = Popup::None;
                    eff
                }
                ConfirmAction::Continue => TuiEffect::None,
            },
            Popup::ConfirmDeleteTrash {
                items,
                confirm_yes,
                scroll,
                ..
            } => match handle_simple_confirm_key(key.code, confirm_yes, scroll, items.len(), 5) {
                ConfirmAction::Close => {
                    self.popup = Popup::None;
                    TuiEffect::None
                }
                ConfirmAction::Confirm => {
                    let eff = TuiEffect::ExecuteTrashDelete {
                        items: items.clone(),
                    };
                    self.popup = Popup::None;
                    eff
                }
                ConfirmAction::Continue => TuiEffect::None,
            },
            Popup::ConfirmEmptyTrash { confirm_yes, .. } => {
                let mut dummy_scroll = 0;
                match handle_simple_confirm_key(key.code, confirm_yes, &mut dummy_scroll, 0, 1) {
                    ConfirmAction::Close => {
                        self.popup = Popup::None;
                        TuiEffect::None
                    }
                    ConfirmAction::Confirm => {
                        self.popup = Popup::None;
                        TuiEffect::ExecuteEmptyTrash
                    }
                    ConfirmAction::Continue => TuiEffect::None,
                }
            }
            Popup::ConfirmRestore {
                summary,
                confirm_yes,
                ..
            } => {
                let mut dummy_scroll = 0;
                match handle_simple_confirm_key(key.code, confirm_yes, &mut dummy_scroll, 0, 1) {
                    ConfirmAction::Close => {
                        self.popup = Popup::None;
                        TuiEffect::None
                    }
                    ConfirmAction::Confirm => {
                        let eff = TuiEffect::ExecuteRestoreBackup(summary.clone());
                        self.popup = Popup::None;
                        eff
                    }
                    ConfirmAction::Continue => TuiEffect::None,
                }
            }
            Popup::ConfirmDeleteBackups {
                targets,
                confirm_yes,
                scroll,
                ..
            } => match handle_simple_confirm_key(key.code, confirm_yes, scroll, targets.len(), 5) {
                ConfirmAction::Close => {
                    self.popup = Popup::None;
                    TuiEffect::None
                }
                ConfirmAction::Confirm => {
                    let paths = targets.iter().map(|b| b.archive_path.clone()).collect();
                    self.popup = Popup::None;
                    TuiEffect::ExecuteDeleteBackups(paths)
                }
                ConfirmAction::Continue => TuiEffect::None,
            },
            Popup::ConfirmPruneBackups {
                doomed,
                confirm_yes,
                scroll,
                ..
            } => match handle_simple_confirm_key(key.code, confirm_yes, scroll, doomed.len(), 5) {
                ConfirmAction::Close => {
                    self.popup = Popup::None;
                    TuiEffect::None
                }
                ConfirmAction::Confirm => {
                    let paths = doomed.iter().map(|b| b.archive_path.clone()).collect();
                    self.popup = Popup::None;
                    TuiEffect::ExecuteDeleteBackups(paths)
                }
                ConfirmAction::Continue => TuiEffect::None,
            },
            Popup::BackupManifest {
                entries, scroll, ..
            } => match key.code {
                KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q') | KeyCode::Char('i') => {
                    self.popup = Popup::None;
                    TuiEffect::None
                }
                KeyCode::Up | KeyCode::Char('k') | KeyCode::PageUp => {
                    *scroll = scroll.saturating_sub(1);
                    TuiEffect::None
                }
                KeyCode::Down | KeyCode::Char('j') | KeyCode::PageDown => {
                    let max_scroll = entries.len().saturating_sub(8);
                    if *scroll < max_scroll {
                        *scroll += 1;
                    }
                    TuiEffect::None
                }
                _ => TuiEffect::None,
            },
            Popup::ConfirmHealthClean {
                entries,
                confirm_yes,
                scroll,
                ..
            } => {
                if matches!(key.code, KeyCode::Char('b') | KeyCode::Char('B')) {
                    self.auto_backup = !self.auto_backup;
                    return TuiEffect::None;
                }
                match handle_simple_confirm_key(key.code, confirm_yes, scroll, entries.len(), 5) {
                    ConfirmAction::Close => {
                        self.popup = Popup::None;
                        TuiEffect::None
                    }
                    ConfirmAction::Confirm => {
                        let eff = TuiEffect::ExecuteHealthClean {
                            entries: entries.clone(),
                            backup: self.auto_backup,
                        };
                        self.popup = Popup::None;
                        eff
                    }
                    ConfirmAction::Continue => TuiEffect::None,
                }
            }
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
            } => match key.code {
                KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('q') => {
                    self.popup = Popup::None;
                    TuiEffect::None
                }
                KeyCode::Up | KeyCode::PageUp => {
                    *scroll = scroll.saturating_sub(1);
                    TuiEffect::None
                }
                KeyCode::Down | KeyCode::PageDown => {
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
                        return TuiEffect::None;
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
            },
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
            } => match key.code {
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
                        return TuiEffect::None;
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
            },
            Popup::ConfirmSudoRemove {
                targets,
                confirm_yes,
                scroll,
            } => match handle_simple_confirm_key(key.code, confirm_yes, scroll, targets.len(), 5) {
                ConfirmAction::Close => {
                    self.popup = Popup::None;
                    TuiEffect::None
                }
                ConfirmAction::Confirm => {
                    let eff = TuiEffect::ExecuteSudoRemove {
                        targets: targets.clone(),
                    };
                    self.popup = Popup::None;
                    eff
                }
                ConfirmAction::Continue => TuiEffect::None,
            },
        }
    }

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
        self.apps_return_root = None;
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
            }
            ViewTab::Apps => {
                if self.selected_app_name.is_some() {
                    self.apps_artifact_cursor_saved = self.cursor;
                } else {
                    self.apps_cursor_saved = self.cursor;
                }
                self.active_tab = ViewTab::Files;
                self.cursor = self.files_cursor_saved;
                self.clamp_cursor();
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

    pub(super) fn enter_selected(&mut self, rows: &[DisplayRow], guard: &SafetyGuard) -> TuiEffect {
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
                    self.fs_trail.clear();
                    self.fs_cursor_history.clear();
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
            DisplayRow::BackupEntry { .. } => {
                self.prepare_restore_backup(guard);
                TuiEffect::None
            }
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
                    self.cursor = self.apps_artifact_cursor_saved;
                    self.clamp_cursor();
                    return TuiEffect::None;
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
