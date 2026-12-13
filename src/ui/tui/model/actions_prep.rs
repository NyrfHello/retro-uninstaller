use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use super::*;
use crate::backup::{BackupSummary, plan_backup_prune};
use crate::pkgmanager::should_query_system_owner;
use crate::process::{RunningProcess, is_direct_process_match};
use crate::safety::SafetyGuard;
use crate::scanner::references::{ConfigReference, scan_config_references};
use crate::scanner::reverse::scan_path_references;
use crate::scanner::{ArtifactCategory, ScanQuery, SystemHealthScan};
use crate::trash::TrashItem;

impl TuiState {
    pub(super) fn open_path_info(
        &mut self,
        mut info: ItemInfo,
        target_path: &std::path::Path,
        guard: &SafetyGuard,
    ) -> TuiEffect {
        info.path = self.paths.display_path(target_path);
        info.safelist_status = match guard.check_deletable(target_path) {
            Ok(()) => "Deletable (with confirmation)".into(),
            Err(err) => format!("Protected: {err}"),
        };
        info.relations = Some(PathRelations {
            owners: Vec::new(),
            references: scan_path_references(target_path, &self.paths),
        });
        let query_owner = should_query_system_owner(target_path, &self.paths);
        self.popup = Popup::Info(info);
        if query_owner {
            TuiEffect::InspectPathOwner(target_path.to_path_buf())
        } else {
            TuiEffect::None
        }
    }

    pub(super) fn open_info(&mut self, rows: &[DisplayRow], guard: &SafetyGuard) -> TuiEffect {
        let Some(row) = rows.get(self.cursor) else {
            return TuiEffect::None;
        };
        match row {
            DisplayRow::FsChild { path, .. } => {
                if let Some(node) = self
                    .current_fs_node()
                    .and_then(|cur| Self::lookup_fs_node(cur, path))
                {
                    let target_path = node.path.clone();
                    let info = ItemInfo {
                        title: node.name.clone(),
                        path: String::new(),
                        apparent_size: node.apparent_size,
                        disk_usage: node.disk_usage,
                        item_count: node.item_count,
                        mtime_secs: node.mtime_secs,
                        kind: if node.is_symlink {
                            "Symbolic Link"
                        } else if node.is_dir {
                            "Directory"
                        } else {
                            "Regular File"
                        }
                        .into(),
                        safelist_status: String::new(),
                        relations: None,
                    };
                    return self.open_path_info(info, &target_path, guard);
                }
            }
            DisplayRow::App {
                name,
                manager,
                is_orphan,
                total_bytes,
                artifact_count,
                ..
            } => {
                let mtime_secs = self
                    .apps
                    .iter()
                    .find(|a| &a.name == name)
                    .map(|a| self.app_mtime_secs(a))
                    .unwrap_or(0);
                self.popup = Popup::Info(ItemInfo {
                    title: name.clone(),
                    path: format!("Manager: {manager}"),
                    apparent_size: *total_bytes,
                    disk_usage: *total_bytes,
                    item_count: *artifact_count as u64,
                    mtime_secs,
                    kind: if *is_orphan {
                        "Orphaned Residual".into()
                    } else {
                        "Installed Application".into()
                    },
                    safelist_status: "Press Enter to inspect paths, or 'p' to purge".into(),
                    relations: None,
                });
            }
            DisplayRow::AppArtifact {
                category,
                path,
                size_bytes,
                ..
            } => {
                let target_path = path.clone();
                let mtime_secs = self.mtime_for_path(&target_path);
                let info = ItemInfo {
                    title: target_path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default(),
                    path: String::new(),
                    apparent_size: *size_bytes,
                    disk_usage: *size_bytes,
                    item_count: 1,
                    mtime_secs,
                    kind: category.label().to_string(),
                    safelist_status: String::new(),
                    relations: None,
                };
                return self.open_path_info(info, &target_path, guard);
            }
            DisplayRow::TrashEntry {
                id,
                original_path,
                deletion_date,
                size_bytes,
                is_dir,
                is_symlink,
                ..
            } => {
                let kind = if *is_symlink {
                    "Symlink (in Trash)"
                } else if *is_dir {
                    "Directory (in Trash)"
                } else {
                    "File (in Trash)"
                };
                let restorable = match guard.check_restorable(original_path) {
                    Ok(()) => "Restorable to original path",
                    Err(_) => "Original path now blocked by SafetyGuard",
                };
                let mtime_secs = self
                    .trash_items
                    .iter()
                    .find(|i| &i.id == id)
                    .map(|i| i.deleted_unix_secs)
                    .unwrap_or(0);
                self.popup = Popup::Info(ItemInfo {
                    title: id.clone(),
                    path: format!(
                        "{} (deleted {})",
                        self.paths.display_path(original_path),
                        deletion_date
                    ),
                    apparent_size: *size_bytes,
                    disk_usage: *size_bytes,
                    item_count: 1,
                    mtime_secs,
                    kind: kind.into(),
                    safelist_status: restorable.into(),
                    relations: None,
                });
            }
            DisplayRow::BackupEntry { summary, .. } => {
                return TuiEffect::InspectBackupArchive(summary.clone());
            }
            DisplayRow::HealthItem { entry, .. } => {
                self.open_health_entry_info(entry);
            }
            DisplayRow::Parent => {}
        }
        TuiEffect::None
    }

    pub(super) fn open_health_entry_info(&mut self, entry: &HealthEntry) {
        let path_str = entry
            .path
            .as_ref()
            .map(|p| self.paths.display_path(p))
            .unwrap_or_else(|| entry.label.clone());
        let kind = match &entry.kind {
            HealthKind::ManagerOrphan { manager, .. } => {
                format!("Unused Package Dependency ({manager})")
            }
            _ => format!("System Health ({})", entry.kind.badge()),
        };
        self.popup = Popup::Info(ItemInfo {
            title: entry.label.clone(),
            path: path_str,
            apparent_size: entry.size_bytes,
            disk_usage: entry.size_bytes,
            item_count: 1,
            mtime_secs: entry
                .path
                .as_deref()
                .map(|p| self.mtime_for_path(p))
                .unwrap_or(0),
            kind,
            safelist_status: entry.reason.clone(),
            relations: None,
        });
    }

    pub(super) fn prepare_delete(&mut self, rows: &[DisplayRow], guard: &SafetyGuard) -> TuiEffect {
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
            let mut targets = Vec::new();
            let mut total_bytes = 0u64;
            for p in &self.marked {
                if let Err(err) = guard.check_deletable(p) {
                    self.popup = Popup::Notice {
                        title: "Safety Guardrail Blocked".into(),
                        message: err.to_string(),
                        is_error: true,
                    };
                    return TuiEffect::None;
                }
                total_bytes = total_bytes.saturating_add(self.size_for_path(p));
                targets.push(p.clone());
            }
            self.popup = Popup::ConfirmDelete {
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

    pub(super) fn mime_health_entry(
        &self,
        r: crate::scanner::references::ConfigReference,
    ) -> HealthEntry {
        HealthEntry {
            id: format!("mime:{}", r.line_number),
            kind: HealthKind::BrokenMimeapp {
                line_number: r.line_number,
            },
            label: format!(
                "{}:{} ({})",
                self.paths.display_path(&r.path),
                r.line_number,
                r.line_preview
            ),
            path: Some(r.path),
            size_bytes: 0,
            reason: "Broken mimeapps.list desktop handler".into(),
        }
    }

    pub fn replace_broken_mimeapps(
        &mut self,
        fresh: Vec<crate::scanner::references::ConfigReference>,
    ) {
        self.health_items
            .retain(|h| !matches!(h.kind, HealthKind::BrokenMimeapp { .. }));
        self.marked_health.retain(|id| !id.starts_with("mime:"));
        for r in fresh {
            self.health_items.push(self.mime_health_entry(r));
        }
        self.clamp_cursor();
    }

    pub fn mark_package_uninstalled_by_id(&mut self, manager: &str, canonical_id: &str) {
        let matching_names: Vec<String> = self
            .apps
            .iter()
            .filter(|a| {
                a.packages
                    .iter()
                    .any(|p| p.manager == manager && p.canonical_id == canonical_id)
            })
            .map(|a| a.name.clone())
            .collect();
        for name in matching_names {
            self.mark_package_uninstalled(&name, manager, canonical_id);
        }
        let health_id = format!("pkg:{manager}:{canonical_id}");
        self.health_items.retain(|h| h.id != health_id);
        self.marked_health.remove(&health_id);
        self.clamp_cursor();
    }

    pub fn apply_health_result(&mut self, report: SystemHealthScan) {
        let mut out = Vec::new();
        for a in report.broken_desktops {
            out.push(HealthEntry {
                id: format!("desktop:{}", a.path.display()),
                kind: HealthKind::BrokenDesktop,
                label: self.paths.display_path(&a.path),
                path: Some(a.path),
                size_bytes: a.size_bytes,
                reason: a.reason,
            });
        }
        for a in report.broken_systemd {
            out.push(HealthEntry {
                id: format!("systemd:{}", a.path.display()),
                kind: HealthKind::BrokenSystemd,
                label: self.paths.display_path(&a.path),
                path: Some(a.path),
                size_bytes: a.size_bytes,
                reason: a.reason,
            });
        }
        for a in report.dead_symlinks {
            out.push(HealthEntry {
                id: format!("symlink:{}", a.path.display()),
                kind: HealthKind::DeadSymlink,
                label: self.paths.display_path(&a.path),
                path: Some(a.path),
                size_bytes: a.size_bytes,
                reason: a.reason,
            });
        }
        for r in report.broken_mimeapps {
            out.push(self.mime_health_entry(r));
        }
        for (mgr, pkg) in report.manager_orphans {
            out.push(HealthEntry {
                id: format!("pkg:{mgr}:{pkg}"),
                kind: HealthKind::ManagerOrphan {
                    manager: mgr.clone(),
                    package: pkg.clone(),
                },
                label: format!("[{mgr}] {pkg}"),
                path: None,
                size_bytes: 0,
                reason: "Unused package manager orphan".into(),
            });
        }
        for a in report.orphan_residuals {
            out.push(HealthEntry {
                id: format!("orphan:{}", a.path.display()),
                kind: HealthKind::OrphanResidual,
                label: self.paths.display_path(&a.path),
                path: Some(a.path),
                size_bytes: a.size_bytes,
                reason: a.reason,
            });
        }
        self.health_items = out;
        self.health_loaded = true;
        self.health_scanning = false;
        let ids: BTreeSet<&str> = self.health_items.iter().map(|h| h.id.as_str()).collect();
        self.marked_health.retain(|id| ids.contains(id.as_str()));
        self.clamp_cursor();
    }

    pub(super) fn filtered_health_items<'a>(
        &'a self,
        filter: &ParsedFilter,
    ) -> Vec<&'a HealthEntry> {
        let mut list: Vec<&HealthEntry> = self
            .health_items
            .iter()
            .filter(|h| filter.matches_health(h))
            .collect();
        list.sort_by(|a, b| {
            let primary = match self.sort_field {
                SortField::Size => a.size_bytes.cmp(&b.size_bytes),
                SortField::Name => a
                    .label
                    .to_ascii_lowercase()
                    .cmp(&b.label.to_ascii_lowercase()),
                SortField::Items => a.kind.badge().cmp(b.kind.badge()),
                SortField::Mtime => 0u64.cmp(&0u64),
            };
            let directed = match self.sort_order {
                SortOrder::Asc => primary,
                SortOrder::Desc => primary.reverse(),
            };
            directed.then_with(|| a.id.cmp(&b.id))
        });
        list
    }

    pub(super) fn selected_health_entries(&self) -> Vec<HealthEntry> {
        if !self.marked_health.is_empty() {
            return self
                .health_items
                .iter()
                .filter(|h| self.marked_health.contains(&h.id))
                .cloned()
                .collect();
        }
        let rows = self.visible_rows();
        if let Some(DisplayRow::HealthItem { entry, .. }) = rows.get(self.cursor) {
            return vec![entry.clone()];
        }
        Vec::new()
    }

    pub(super) fn prepare_clean_health(&mut self) -> TuiEffect {
        let entries = self.selected_health_entries();
        if !entries.is_empty() {
            let total_bytes = entries.iter().map(|e| e.size_bytes).sum();
            self.popup = Popup::ConfirmHealthClean {
                entries,
                total_bytes,
                confirm_yes: false,
                scroll: 0,
            };
        }
        TuiEffect::None
    }

    pub(super) fn filtered_backup_items<'a>(
        &'a self,
        filter: &ParsedFilter,
    ) -> Vec<&'a BackupSummary> {
        let mut list: Vec<&BackupSummary> = self
            .backups
            .iter()
            .filter(|b| filter.matches_backup(b))
            .collect();
        list.sort_by(|a, b| {
            let primary = match self.sort_field {
                SortField::Size => a.archive_size_bytes.cmp(&b.archive_size_bytes),
                SortField::Name => a
                    .target
                    .to_ascii_lowercase()
                    .cmp(&b.target.to_ascii_lowercase()),
                SortField::Items => a.entry_count.cmp(&b.entry_count),
                SortField::Mtime => a.created_unix_secs.cmp(&b.created_unix_secs),
            };
            let directed = match self.sort_order {
                SortOrder::Asc => primary,
                SortOrder::Desc => primary.reverse(),
            };
            directed.then_with(|| a.file_name.cmp(&b.file_name))
        });
        list
    }

    pub(super) fn selected_backup_items(&self) -> Vec<BackupSummary> {
        if !self.marked_backups.is_empty() {
            return self
                .backups
                .iter()
                .filter(|b| self.marked_backups.contains(&b.archive_path))
                .cloned()
                .collect();
        }
        let rows = self.visible_rows();
        if let Some(DisplayRow::BackupEntry { summary, .. }) = rows.get(self.cursor) {
            return vec![summary.clone()];
        }
        Vec::new()
    }

    pub(super) fn prepare_restore_backup(&mut self, guard: &SafetyGuard) {
        let rows = self.visible_rows();
        if let Some(DisplayRow::BackupEntry { summary, .. }) = rows.get(self.cursor) {
            let collisions =
                match crate::backup::detect_restore_collisions(&summary.archive_path, guard) {
                    Ok(cols) => cols,
                    Err(err) if summary.archive_path.exists() => {
                        self.popup = Popup::Notice {
                            title: "Backup Archive Error".into(),
                            message: format!("Cannot inspect {}: {err}", summary.file_name),
                            is_error: true,
                        };
                        return;
                    }
                    Err(_) => Vec::new(),
                };
            self.popup = Popup::ConfirmRestore {
                summary: summary.clone(),
                collisions,
                confirm_yes: false,
            };
        }
    }

    pub(super) fn prepare_delete_backups(&mut self) -> TuiEffect {
        let targets = self.selected_backup_items();
        if !targets.is_empty() {
            let total_bytes = targets.iter().map(|b| b.archive_size_bytes).sum();
            self.popup = Popup::ConfirmDeleteBackups {
                targets,
                total_bytes,
                confirm_yes: false,
                scroll: 0,
            };
        }
        TuiEffect::None
    }

    pub(super) fn prepare_prune_backups(&mut self) {
        let mut newest_first = self.backups.clone();
        newest_first.sort_by(|a, b| {
            b.created_unix_secs
                .cmp(&a.created_unix_secs)
                .then_with(|| b.file_name.cmp(&a.file_name))
        });
        let now_secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let doomed: Vec<BackupSummary> = plan_backup_prune(&newest_first, Some(5), None, now_secs)
            .into_iter()
            .cloned()
            .collect();
        if doomed.is_empty() {
            self.popup = Popup::Notice {
                title: "Prune Backups".into(),
                message: "5 or fewer rollback archives found; nothing to prune.".into(),
                is_error: false,
            };
        } else {
            self.popup = Popup::ConfirmPruneBackups {
                doomed,
                keep_count: 5,
                confirm_yes: false,
                scroll: 0,
            };
        }
    }

    pub(super) fn filtered_trash_items<'a>(&'a self, filter: &ParsedFilter) -> Vec<&'a TrashItem> {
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

    pub(super) fn selected_trash_items(&self) -> Vec<TrashItem> {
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

    pub(super) fn prepare_restore_trash(&mut self) {
        let items = self.selected_trash_items();
        if !items.is_empty() {
            self.popup = Popup::ConfirmRestoreTrash {
                items,
                confirm_yes: false,
                scroll: 0,
            };
        }
    }

    pub(super) fn prepare_delete_trash(&mut self) -> TuiEffect {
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

    pub(super) fn check_trash_allowed(
        &self,
        p: &Path,
        guard: &SafetyGuard,
    ) -> std::result::Result<(), String> {
        crate::trash::check_trashable(p, &self.paths, guard).map_err(|e| e.to_string())
    }

    pub(super) fn collect_app_trash_targets(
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

    pub(super) fn prepare_trash(&mut self, rows: &[DisplayRow], guard: &SafetyGuard) -> TuiEffect {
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

    pub(super) fn prepare_trim_cache(&mut self, guard: &SafetyGuard) {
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

    pub(super) fn prepare_purge_app(&mut self, rows: &[DisplayRow]) -> TuiEffect {
        if self.active_tab != ViewTab::Apps {
            return TuiEffect::None;
        }
        if self.selected_app_name.is_none() && self.marked_apps.len() > 1 {
            let app_names: Vec<String> = self
                .apps
                .iter()
                .filter(|a| self.marked_apps.contains(&a.name))
                .map(|a| a.name.clone())
                .collect();
            if !app_names.is_empty() {
                return TuiEffect::PrepareBatchPurge { app_names };
            }
            return TuiEffect::None;
        }
        let app_name_opt = if let Some(ref selected) = self.selected_app_name {
            Some(selected.clone())
        } else if self.marked_apps.len() == 1 {
            self.marked_apps.iter().next().cloned()
        } else if let Some(DisplayRow::App { name, .. }) = rows.get(self.cursor) {
            Some(name.clone())
        } else {
            None
        };

        let Some(name) = app_name_opt else {
            return TuiEffect::None;
        };
        if self.apps.iter().any(|a| a.name == name) {
            return TuiEffect::PreparePurgeApp { app_name: name };
        }
        TuiEffect::None
    }

    pub fn open_confirm_purge_app(&mut self, app_name: &str, running_procs: Vec<RunningProcess>) {
        self.open_confirm_purge_app_with_deps(app_name, running_procs, Vec::new(), Vec::new());
    }

    pub fn open_confirm_purge_app_with_deps(
        &mut self,
        app_name: &str,
        running_procs: Vec<RunningProcess>,
        required_by: Vec<String>,
        removal_preview: Vec<String>,
    ) {
        if let Some(app) = self.apps.iter().find(|a| a.name == app_name) {
            let query = ScanQuery::from_packages(&app.name, &app.packages);
            let references = scan_config_references(&query, &self.paths);
            let direct_procs: Vec<RunningProcess> = running_procs
                .into_iter()
                .filter(|p| is_direct_process_match(p, &query.terms))
                .collect();
            let stop_running = !direct_procs.is_empty();
            let clean_mimeapps = references.iter().any(|r| r.is_mimeapps);
            self.popup = Popup::ConfirmPurgeApp {
                app: app.clone(),
                confirm_yes: false,
                purge_native: true,
                running_procs: direct_procs,
                stop_running,
                references,
                required_by,
                removal_preview,
                clean_mimeapps,
                scroll: 0,
            };
        }
    }

    pub fn open_confirm_purge_batch_with_deps(
        &mut self,
        app_names: &[String],
        running_procs: Vec<RunningProcess>,
        required_by: Vec<String>,
        removal_preview: Vec<String>,
    ) {
        let apps: Vec<AppFootprint> = self
            .apps
            .iter()
            .filter(|a| app_names.iter().any(|n| n == &a.name))
            .cloned()
            .collect();
        if apps.is_empty() {
            return;
        }
        let mut combined_terms: BTreeSet<String> = BTreeSet::new();
        let mut references: Vec<ConfigReference> = Vec::new();
        for app in &apps {
            let q = ScanQuery::from_packages(&app.name, &app.packages);
            for t in &q.terms {
                combined_terms.insert(t.clone());
            }
            for r in scan_config_references(&q, &self.paths) {
                if !references.iter().any(|existing| {
                    existing.path == r.path
                        && existing.line_number == r.line_number
                        && existing.line_preview == r.line_preview
                }) {
                    references.push(r);
                }
            }
        }
        let terms_vec: Vec<String> = combined_terms.into_iter().collect();
        let direct_procs: Vec<RunningProcess> = running_procs
            .into_iter()
            .filter(|p| is_direct_process_match(p, &terms_vec))
            .collect();
        let stop_running = !direct_procs.is_empty();
        let clean_mimeapps = references.iter().any(|r| r.is_mimeapps);
        self.popup = Popup::ConfirmPurgeBatch {
            apps,
            confirm_yes: false,
            purge_native: true,
            running_procs: direct_procs,
            stop_running,
            references,
            required_by,
            removal_preview,
            clean_mimeapps,
            scroll: 0,
        };
    }
}
