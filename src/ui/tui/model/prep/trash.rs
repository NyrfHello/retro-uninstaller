use std::path::{Path, PathBuf};

use crate::safety::SafetyGuard;
use crate::trash::TrashItem;
use crate::ui::tui::scanner_bg::AppFootprint;

use super::super::filter::ParsedFilter;
use super::super::{DisplayRow, Popup, SortField, SortOrder, TuiEffect, TuiState, ViewTab};

impl TuiState {
    pub(in crate::ui::tui::model) fn filtered_trash_items<'a>(
        &'a self,
        filter: &ParsedFilter,
    ) -> Vec<&'a TrashItem> {
        let mut list: Vec<&TrashItem> = self
            .trash_items
            .iter()
            .filter(|i| filter.matches_trash(i))
            .collect();
        list.sort_by(|a, b| {
            let primary = match self.sort_field {
                SortField::Size => a.size_bytes.cmp(&b.size_bytes),
                SortField::Name => a
                    .original_path
                    .to_string_lossy()
                    .to_ascii_lowercase()
                    .cmp(&b.original_path.to_string_lossy().to_ascii_lowercase()),
                SortField::Mtime => a.deleted_unix_secs.cmp(&b.deleted_unix_secs),
                SortField::Items => 1usize.cmp(&1usize),
            };
            let directed = match self.sort_order {
                SortOrder::Asc => primary,
                SortOrder::Desc => primary.reverse(),
            };
            directed.then_with(|| a.id.cmp(&b.id))
        });
        list
    }

    fn selected_trash_items(&self) -> Vec<TrashItem> {
        if !self.marked_trash.is_empty() {
            return self
                .trash_items
                .iter()
                .filter(|i| self.marked_trash.contains(&i.id))
                .cloned()
                .collect();
        }
        let rows = self.visible_rows();
        if let Some(DisplayRow::TrashEntry { id, .. }) = rows.get(self.cursor)
            && let Some(found) = self.trash_items.iter().find(|i| &i.id == id)
        {
            return vec![found.clone()];
        }
        Vec::new()
    }

    pub(in crate::ui::tui::model) fn prepare_restore_trash(&mut self) {
        let items = self.selected_trash_items();
        if !items.is_empty() {
            self.popup = Popup::ConfirmRestoreTrash {
                items,
                confirm_yes: false,
                scroll: 0,
            };
        }
    }

    pub(in crate::ui::tui::model) fn prepare_delete_trash(&mut self) -> TuiEffect {
        let items = self.selected_trash_items();
        if !items.is_empty() {
            let total_bytes = items.iter().map(|i| i.size_bytes).sum();
            self.popup = Popup::ConfirmDeleteTrash {
                items,
                total_bytes,
                confirm_yes: false,
                scroll: 0,
            };
        }
        TuiEffect::None
    }

    fn check_trash_allowed(
        &self,
        p: &Path,
        guard: &SafetyGuard,
    ) -> std::result::Result<(), String> {
        crate::trash::check_trashable(p, &self.paths, guard).map_err(|e| e.to_string())
    }

    fn collect_app_trash_targets(
        &self,
        app: &AppFootprint,
        guard: &SafetyGuard,
        targets: &mut Vec<PathBuf>,
        total_bytes: &mut u64,
    ) -> bool {
        let has_native = app.packages.iter().any(|p| p.manager != "standalone");
        for art in &app.artifacts {
            if self.check_trash_allowed(&art.path, guard).is_ok() && !targets.contains(&art.path) {
                *total_bytes = total_bytes.saturating_add(art.size_bytes);
                targets.push(art.path.clone());
            }
        }
        if !has_native {
            for pkg in &app.packages {
                for sp in &pkg.standalone_paths {
                    if self.check_trash_allowed(sp, guard).is_ok() && !targets.contains(sp) {
                        *total_bytes = total_bytes.saturating_add(self.size_for_path(sp));
                        targets.push(sp.clone());
                    }
                }
            }
        }
        has_native
    }

    pub(in crate::ui::tui::model) fn prepare_trash(
        &mut self,
        rows: &[DisplayRow],
        guard: &SafetyGuard,
    ) -> TuiEffect {
        if self.active_tab == ViewTab::Apps
            && self.selected_app_name.is_none()
            && !self.marked_apps.is_empty()
        {
            let selected_apps: Vec<&AppFootprint> = self
                .apps
                .iter()
                .filter(|a| self.marked_apps.contains(&a.name))
                .collect();
            let mut targets = Vec::new();
            let mut total_bytes = 0u64;
            let mut all_have_native = !selected_apps.is_empty();
            for app in &selected_apps {
                all_have_native &=
                    self.collect_app_trash_targets(app, guard, &mut targets, &mut total_bytes);
            }
            if targets.is_empty() {
                self.popup = Popup::Notice {
                    title: "Move to Trash".into(),
                    message: if all_have_native {
                        "Native system packages cannot be moved to Trash directly; press 'p' to Purge.".into()
                    } else {
                        "No trashable paths found for marked app(s).".into()
                    },
                    is_error: false,
                };
                return TuiEffect::None;
            }
            self.popup = Popup::ConfirmTrash {
                title: format!("{} marked app(s) trashable path(s)", selected_apps.len()),
                targets,
                total_bytes,
                confirm_yes: false,
                scroll: 0,
            };
            return TuiEffect::None;
        }

        if !self.marked.is_empty() {
            let mut targets = Vec::new();
            let mut total_bytes = 0u64;
            for p in &self.marked {
                if let Err(msg) = self.check_trash_allowed(p, guard) {
                    self.popup = Popup::Notice {
                        title: "Safety Guardrail Blocked".into(),
                        message: msg,
                        is_error: true,
                    };
                    return TuiEffect::None;
                }
                total_bytes = total_bytes.saturating_add(self.size_for_path(p));
                targets.push(p.clone());
            }
            self.popup = Popup::ConfirmTrash {
                title: format!("{} marked item(s)", targets.len()),
                targets,
                total_bytes,
                confirm_yes: false,
                scroll: 0,
            };
            return TuiEffect::None;
        }

        let Some(row) = rows.get(self.cursor) else {
            return TuiEffect::None;
        };
        match row {
            DisplayRow::FsChild {
                name,
                path,
                size_bytes,
                ..
            } => {
                if let Err(msg) = self.check_trash_allowed(path, guard) {
                    self.popup = Popup::Notice {
                        title: "Safety Guardrail Blocked".into(),
                        message: msg,
                        is_error: true,
                    };
                    return TuiEffect::None;
                }
                self.popup = Popup::ConfirmTrash {
                    title: name.clone(),
                    targets: vec![path.clone()],
                    total_bytes: *size_bytes,
                    confirm_yes: false,
                    scroll: 0,
                };
            }
            DisplayRow::AppArtifact {
                path, size_bytes, ..
            } => {
                if let Err(msg) = self.check_trash_allowed(path, guard) {
                    self.popup = Popup::Notice {
                        title: "Safety Guardrail Blocked".into(),
                        message: msg,
                        is_error: true,
                    };
                    return TuiEffect::None;
                }
                self.popup = Popup::ConfirmTrash {
                    title: self.paths.display_path(path),
                    targets: vec![path.clone()],
                    total_bytes: *size_bytes,
                    confirm_yes: false,
                    scroll: 0,
                };
            }
            DisplayRow::App { name, .. } => {
                let mut targets = Vec::new();
                let mut total_bytes = 0u64;
                let has_native = self
                    .apps
                    .iter()
                    .find(|a| &a.name == name)
                    .is_some_and(|app| {
                        self.collect_app_trash_targets(app, guard, &mut targets, &mut total_bytes)
                    });
                if targets.is_empty() {
                    self.popup = Popup::Notice {
                        title: "Move to Trash".into(),
                        message: if has_native {
                            "Native system packages cannot be moved to Trash directly; press 'p' to Purge.".into()
                        } else {
                            "No trashable paths found for selected item.".into()
                        },
                        is_error: false,
                    };
                    return TuiEffect::None;
                }
                self.popup = Popup::ConfirmTrash {
                    title: format!("{name} residual/user path(s)"),
                    targets,
                    total_bytes,
                    confirm_yes: false,
                    scroll: 0,
                };
            }
            DisplayRow::Parent
            | DisplayRow::TrashEntry { .. }
            | DisplayRow::BackupEntry { .. }
            | DisplayRow::HealthItem { .. } => {}
        }
        TuiEffect::None
    }
}
