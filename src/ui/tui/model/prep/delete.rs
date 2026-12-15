use std::path::{Path, PathBuf};

use crate::disktree::{is_preserved_toolchain_cache, is_user_cache_dir};
use crate::paths::SystemPaths;
use crate::safety::SafetyGuard;
use crate::scanner::ArtifactCategory;
use crate::ui::tui::scanner_bg::FsNode;

use super::super::{DisplayRow, Popup, SizeMode, ToolScreen, TuiEffect, TuiState, ViewTab};

impl TuiState {
    /// Validates every marked path against the safety rule, deduplicates nested children
    /// covered by a marked ancestor, and sums top-level sizes once.
    pub(in crate::ui::tui::model) fn collect_validated_marked_targets<F>(
        &mut self,
        check: F,
    ) -> Option<(Vec<PathBuf>, u64)>
    where
        F: Fn(&Path) -> std::result::Result<(), String>,
    {
        for p in &self.marked {
            if let Err(msg) = check(p) {
                self.popup = Popup::Notice {
                    title: "Safety Guardrail Blocked".into(),
                    message: msg,
                    is_error: true,
                };
                return None;
            }
        }
        let mut targets: Vec<PathBuf> = Vec::new();
        let mut total_bytes = 0u64;
        for p in &self.marked {
            if targets.iter().any(|anc| p != anc && p.starts_with(anc)) {
                continue;
            }
            total_bytes = total_bytes.saturating_add(self.size_for_path(p));
            targets.push(p.clone());
        }
        Some((targets, total_bytes))
    }

    pub(in crate::ui::tui::model) fn prepare_delete(
        &mut self,
        rows: &[DisplayRow],
        guard: &SafetyGuard,
    ) -> TuiEffect {
        if self.active_screen == Some(ToolScreen::Trash) {
            return self.prepare_delete_trash();
        }
        if self.active_screen == Some(ToolScreen::Restore) {
            return self.prepare_delete_backups();
        }
        if self.active_screen == Some(ToolScreen::Health) {
            return self.prepare_clean_health();
        }
        if self.active_tab == ViewTab::Apps
            && self.selected_app_name.is_none()
            && !self.marked_apps.is_empty()
        {
            return self.prepare_purge_app(rows);
        }

        if !self.marked.is_empty() {
            if let Some((targets, total_bytes)) = self.collect_validated_marked_targets(|p| {
                guard.check_deletable(p).map_err(|e| e.to_string())
            }) {
                self.popup = Popup::ConfirmDelete {
                    title: format!("{} marked item(s)", targets.len()),
                    targets,
                    total_bytes,
                    confirm_yes: false,
                    scroll: 0,
                };
            }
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
                if let Err(err) = guard.check_deletable(path) {
                    self.popup = Popup::Notice {
                        title: "Safety Guardrail Blocked".into(),
                        message: err.to_string(),
                        is_error: true,
                    };
                    return TuiEffect::None;
                }
                self.popup = Popup::ConfirmDelete {
                    title: name.clone(),
                    targets: vec![path.clone()],
                    total_bytes: *size_bytes,
                    confirm_yes: false,
                    scroll: 0,
                };
                TuiEffect::None
            }
            DisplayRow::AppArtifact {
                path, size_bytes, ..
            } => {
                if let Err(err) = guard.check_deletable(path) {
                    self.popup = Popup::Notice {
                        title: "Safety Guardrail Blocked".into(),
                        message: err.to_string(),
                        is_error: true,
                    };
                    return TuiEffect::None;
                }
                self.popup = Popup::ConfirmDelete {
                    title: self.paths.display_path(path),
                    targets: vec![path.clone()],
                    total_bytes: *size_bytes,
                    confirm_yes: false,
                    scroll: 0,
                };
                TuiEffect::None
            }
            DisplayRow::App { .. } => self.prepare_purge_app(rows),
            DisplayRow::Parent
            | DisplayRow::TrashEntry { .. }
            | DisplayRow::BackupEntry { .. }
            | DisplayRow::HealthItem { .. } => TuiEffect::None,
        }
    }

    pub(in crate::ui::tui::model) fn prepare_trim_cache(&mut self, guard: &SafetyGuard) {
        let mut caches = Vec::new();
        let mut total = 0u64;

        match self.active_tab {
            ViewTab::Files => {
                let Some(node) = self.current_fs_node() else {
                    return;
                };
                collect_cache_fs_nodes(
                    node,
                    self.size_mode,
                    &self.paths,
                    guard,
                    &mut caches,
                    &mut total,
                );
            }
            ViewTab::Apps => {
                if let Some(ref sel) = self.selected_app_name
                    && let Some(app) = self.apps.iter().find(|a| &a.name == sel)
                {
                    for art in &app.artifacts {
                        if art.category == ArtifactCategory::Cache
                            && !is_preserved_toolchain_cache(&art.path, &self.paths)
                            && guard.check_deletable(&art.path).is_ok()
                        {
                            caches.push(art.path.clone());
                            total = total.saturating_add(art.size_bytes);
                        }
                    }
                }
            }
        }

        if caches.is_empty() {
            self.popup = Popup::Notice {
                title: "Trim Cache".into(),
                message: "No safe cache directories found under current view.".into(),
                is_error: false,
            };
            return;
        }
        self.popup = Popup::ConfirmDelete {
            title: format!("{} cache dir(s)", caches.len()),
            targets: caches,
            total_bytes: total,
            confirm_yes: false,
            scroll: 0,
        };
    }
}

fn collect_cache_fs_nodes(
    node: &FsNode,
    size_mode: SizeMode,
    paths: &SystemPaths,
    guard: &SafetyGuard,
    out: &mut Vec<PathBuf>,
    total: &mut u64,
) {
    collect_cache_fs_nodes_inner(node, size_mode, paths, guard, out, total);
}

fn collect_cache_fs_nodes_inner(
    node: &FsNode,
    size_mode: SizeMode,
    paths: &SystemPaths,
    guard: &SafetyGuard,
    out: &mut Vec<PathBuf>,
    total: &mut u64,
) {
    if is_preserved_toolchain_cache(&node.path, paths) {
        return;
    }
    if node.is_dir
        && node.is_cache
        && is_user_cache_dir(&node.path, true, paths)
        && guard.check_deletable(&node.path).is_ok()
    {
        out.push(node.path.clone());
        let sz = match size_mode {
            SizeMode::DiskUsage => node.disk_usage,
            SizeMode::Apparent => node.apparent_size,
        };
        *total = total.saturating_add(sz);
        return;
    }
    for c in &node.children {
        collect_cache_fs_nodes_inner(c, size_mode, paths, guard, out, total);
    }
}
