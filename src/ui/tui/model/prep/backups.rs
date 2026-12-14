use std::time::{SystemTime, UNIX_EPOCH};

use crate::backup::{BackupSummary, plan_backup_prune};
use crate::safety::SafetyGuard;

use super::super::filter::ParsedFilter;
use super::super::{DisplayRow, Popup, SortField, SortOrder, TuiEffect, TuiState};

impl TuiState {
    pub(in crate::ui::tui::model) fn filtered_backup_items<'a>(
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

    fn selected_backup_items(&self) -> Vec<BackupSummary> {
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

    pub(in crate::ui::tui::model) fn prepare_restore_backup(&mut self, guard: &SafetyGuard) {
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
                remove_after_restore: true,
                confirm_yes: false,
            };
        }
    }

    pub(in crate::ui::tui::model) fn prepare_delete_backups(&mut self) -> TuiEffect {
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

    pub(in crate::ui::tui::model) fn prepare_prune_backups(&mut self) {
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
}
