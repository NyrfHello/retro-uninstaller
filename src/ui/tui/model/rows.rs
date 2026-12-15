use crate::scanner::Artifact;
use crate::ui::tui::scanner_bg::AppFootprint;

use super::filter::ParsedFilter;
use super::{DisplayRow, SortField, SortOrder, ToolScreen, TuiState, ViewTab};

impl TuiState {
    pub fn current_total_bytes(&self) -> u64 {
        if let Some(screen) = self.active_screen {
            return match screen {
                ToolScreen::Trash => self.trash_items.iter().map(|i| i.size_bytes).sum(),
                ToolScreen::Restore => self.backups.iter().map(|b| b.archive_size_bytes).sum(),
                ToolScreen::Health => self.health_items.iter().map(|h| h.size_bytes).sum(),
            };
        }
        match self.active_tab {
            ViewTab::Files => self
                .current_fs_node()
                .map(|n| self.node_size(n))
                .unwrap_or(0),
            ViewTab::Apps => {
                if let Some(ref app_name) = self.selected_app_name {
                    self.apps
                        .iter()
                        .find(|a| &a.name == app_name)
                        .map(|a| a.total_bytes)
                        .unwrap_or(0)
                } else {
                    self.apps.iter().map(|a| a.total_bytes).sum()
                }
            }
        }
    }

    pub fn current_apparent_bytes(&self) -> u64 {
        if let Some(screen) = self.active_screen {
            return match screen {
                ToolScreen::Trash | ToolScreen::Restore | ToolScreen::Health => {
                    self.current_total_bytes()
                }
            };
        }
        match self.active_tab {
            ViewTab::Files => self.current_fs_node().map(|n| n.apparent_size).unwrap_or(0),
            ViewTab::Apps => self.current_total_bytes(),
        }
    }

    pub fn current_item_count(&self) -> u64 {
        if let Some(screen) = self.active_screen {
            return match screen {
                ToolScreen::Trash => self.trash_items.len() as u64,
                ToolScreen::Restore => self.backups.len() as u64,
                ToolScreen::Health => self.health_items.len() as u64,
            };
        }
        match self.active_tab {
            ViewTab::Files => self.current_fs_node().map(|n| n.item_count).unwrap_or(0),
            ViewTab::Apps => {
                if let Some(ref app_name) = self.selected_app_name {
                    self.apps
                        .iter()
                        .find(|a| &a.name == app_name)
                        .map(|a| a.artifacts.len() as u64)
                        .unwrap_or(0)
                } else {
                    self.apps.len() as u64
                }
            }
        }
    }

    fn filtered_app_artifacts<'a>(
        &'a self,
        app: &'a AppFootprint,
        filter: &'a ParsedFilter,
    ) -> impl Iterator<Item = &'a Artifact> {
        app.artifacts.iter().filter(move |a| {
            filter.matches_artifact(
                a,
                self.fs_tree.as_ref(),
                |p| self.cached_path_kind(p),
                self.filter_deep,
            )
        })
    }

    fn filtered_apps<'a>(
        apps: &'a [AppFootprint],
        filter: &'a ParsedFilter,
    ) -> impl Iterator<Item = &'a AppFootprint> {
        apps.iter().filter(move |a| filter.matches_app(a))
    }

    pub(super) fn deep_find_supported(&self) -> bool {
        self.active_screen.is_none()
            && (self.active_tab == ViewTab::Files || self.selected_app_name.is_some())
    }

    /// Counts currently visible rows consistently with `visible_rows()`.
    pub fn visible_row_count(&self) -> usize {
        if let Some(screen) = self.active_screen {
            let filter = ParsedFilter::parse(&self.filter_query);
            return match screen {
                ToolScreen::Trash => self
                    .trash_items
                    .iter()
                    .filter(|i| filter.matches_trash(i))
                    .count(),
                ToolScreen::Restore => self
                    .backups
                    .iter()
                    .filter(|b| filter.matches_backup(b))
                    .count(),
                ToolScreen::Health => self
                    .health_items
                    .iter()
                    .filter(|h| filter.matches_health(h))
                    .count(),
            };
        }
        match self.active_tab {
            ViewTab::Files => {
                let parent = usize::from(!self.fs_trail.is_empty());
                if self.current_fs_node().is_none() {
                    return parent;
                }
                parent + self.with_cached_fs_search(|snap| snap.items.len())
            }
            ViewTab::Apps => {
                let filter = ParsedFilter::parse(&self.filter_query);
                if let Some(ref app_name) = self.selected_app_name {
                    let count = self
                        .apps
                        .iter()
                        .find(|a| &a.name == app_name)
                        .map(|app| self.filtered_app_artifacts(app, &filter).count())
                        .unwrap_or(0);
                    1 + count
                } else {
                    Self::filtered_apps(&self.apps, &filter).count()
                }
            }
        }
    }

    pub fn visible_rows(&self) -> Vec<DisplayRow> {
        let filter = ParsedFilter::parse(&self.filter_query);
        let mut rows = Vec::new();
        if let Some(screen) = self.active_screen {
            match screen {
                ToolScreen::Trash => {
                    for item in self.filtered_trash_items(&filter) {
                        rows.push(DisplayRow::TrashEntry {
                            id: item.id.clone(),
                            original_path: item.original_path.clone(),
                            deletion_date: item.deletion_date.clone(),
                            size_bytes: item.size_bytes,
                            is_dir: item.is_dir,
                            is_symlink: item.is_symlink,
                            marked: self.marked_trash.contains(&item.id),
                        });
                    }
                }
                ToolScreen::Restore => {
                    for b in self.filtered_backup_items(&filter) {
                        rows.push(DisplayRow::BackupEntry {
                            summary: b.clone(),
                            marked: self.marked_backups.contains(&b.archive_path),
                        });
                    }
                }
                ToolScreen::Health => {
                    for h in self.filtered_health_items(&filter) {
                        rows.push(DisplayRow::HealthItem {
                            entry: h.clone(),
                            marked: self.marked_health.contains(&h.id),
                        });
                    }
                }
            }
            return rows;
        }

        match self.active_tab {
            ViewTab::Files => {
                if !self.fs_trail.is_empty() {
                    rows.push(DisplayRow::Parent);
                }
                if self.current_fs_node().is_none() {
                    return rows;
                }
                self.with_cached_fs_search(|snap| {
                    for item in &snap.items {
                        rows.push(DisplayRow::FsChild {
                            name: item.name.clone(),
                            path: item.path.clone(),
                            size_bytes: item.size_bytes,
                            item_count: item.item_count,
                            mtime_secs: item.mtime_secs,
                            is_dir: item.is_dir,
                            is_symlink: item.is_symlink,
                            is_hidden: item.is_hidden,
                            is_cache: item.is_cache,
                            read_error: item.read_error,
                            marked: self.marked.contains(&item.path),
                        });
                    }
                });
            }
            ViewTab::Apps => {
                if let Some(ref app_name) = self.selected_app_name {
                    rows.push(DisplayRow::Parent);
                    if let Some(app) = self.apps.iter().find(|a| &a.name == app_name) {
                        let mut arts: Vec<_> = self.filtered_app_artifacts(app, &filter).collect();
                        arts.sort_by(|a, b| {
                            let ord = match self.sort_field {
                                SortField::Name => a
                                    .path
                                    .to_string_lossy()
                                    .to_ascii_lowercase()
                                    .cmp(&b.path.to_string_lossy().to_ascii_lowercase()),
                                SortField::Mtime => self
                                    .mtime_for_path(&a.path)
                                    .cmp(&self.mtime_for_path(&b.path)),
                                _ => a.size_bytes.cmp(&b.size_bytes),
                            };
                            let directed = match self.sort_order {
                                SortOrder::Asc => ord,
                                SortOrder::Desc => ord.reverse(),
                            };
                            directed.then_with(|| a.path.cmp(&b.path))
                        });
                        for a in arts {
                            rows.push(DisplayRow::AppArtifact {
                                category: a.category,
                                path: a.path.clone(),
                                size_bytes: a.size_bytes,
                                marked: self.marked.contains(&a.path),
                            });
                        }
                    }
                } else {
                    let mut list: Vec<&AppFootprint> =
                        Self::filtered_apps(&self.apps, &filter).collect();
                    list.sort_by(|a, b| {
                        let ord = match self.sort_field {
                            SortField::Name => a
                                .name
                                .to_ascii_lowercase()
                                .cmp(&b.name.to_ascii_lowercase()),
                            SortField::Items => a.artifacts.len().cmp(&b.artifacts.len()),
                            SortField::Mtime => self.app_mtime_secs(a).cmp(&self.app_mtime_secs(b)),
                            _ => a.total_bytes.cmp(&b.total_bytes),
                        };
                        let directed = match self.sort_order {
                            SortOrder::Asc => ord,
                            SortOrder::Desc => ord.reverse(),
                        };
                        directed.then_with(|| a.name.cmp(&b.name))
                    });
                    for a in list {
                        rows.push(DisplayRow::App {
                            name: a.name.clone(),
                            manager: a.manager.clone(),
                            is_orphan: a.is_orphan,
                            pkg_bytes: a.pkg_bytes,
                            total_bytes: a.total_bytes,
                            artifact_count: a.artifacts.len(),
                            marked: self.marked_apps.contains(&a.name),
                        });
                    }
                }
            }
        }
        rows
    }

    pub fn clamp_cursor(&mut self) {
        let len = self.visible_row_count();
        if len == 0 {
            self.cursor = 0;
        } else if self.cursor >= len {
            self.cursor = len - 1;
        }
    }
}
