use std::collections::BTreeSet;

use crate::scanner::SystemHealthScan;
use crate::scanner::references::ConfigReference;

use super::super::filter::ParsedFilter;
use super::super::{
    DisplayRow, HealthEntry, HealthKind, Popup, SortField, SortOrder, TuiEffect, TuiState,
};

impl TuiState {
    fn mime_health_entry(&self, r: ConfigReference) -> HealthEntry {
        HealthEntry {
            id: format!("mime:{}:{}", r.path.display(), r.line_number),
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

    pub fn replace_broken_mimeapps(&mut self, fresh: Vec<ConfigReference>) {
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
        if !report.failed_managers.is_empty() {
            self.status_msg = format!(
                "Warning: {} query failed; orphan/Flatpak checks skipped",
                report.failed_managers.join(", ")
            );
        } else if self.status_msg == "Scanning system health..." {
            self.status_msg.clear();
        }
    }

    pub(in crate::ui::tui::model) fn filtered_health_items<'a>(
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

    fn selected_health_entries(&self) -> Vec<HealthEntry> {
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

    pub(in crate::ui::tui::model) fn prepare_clean_health(&mut self) -> TuiEffect {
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
}
