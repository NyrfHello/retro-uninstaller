use crate::backup::BackupSummary;
use crate::scanner::{Artifact, ArtifactCategory};
use crate::trash::TrashItem;
use crate::ui::tui::scanner_bg::{AppFootprint, FsNode};

use super::super::{HealthEntry, HealthKind, TuiState};
use super::ParsedFilter;
use super::tokens::{TypeFilter, subtree_matches_all_terms};

impl ParsedFilter {
    pub(in crate::ui::tui::model) fn matches_app(&self, app: &AppFootprint) -> bool {
        if !self
            .size_filters
            .iter()
            .all(|(c, t)| c.check(app.total_bytes, *t))
        {
            return false;
        }
        for tf in &self.type_filters {
            let ok = match tf {
                TypeFilter::Orphan => app.is_orphan,
                TypeFilter::Installed => !app.is_orphan,
                TypeFilter::Cache => app
                    .artifacts
                    .iter()
                    .any(|a| a.category == ArtifactCategory::Cache),
                TypeFilter::Manager(mgr) => {
                    app.manager
                        .split(',')
                        .any(|m| m.trim().eq_ignore_ascii_case(mgr))
                        || (mgr.eq_ignore_ascii_case("appimage")
                            && app.packages.iter().any(|p| {
                                p.standalone_paths.iter().any(|sp| {
                                    sp.extension()
                                        .is_some_and(|e| e.eq_ignore_ascii_case("appimage"))
                                })
                            }))
                }
                _ => false,
            };
            if !ok {
                return false;
            }
        }
        if self.terms.is_empty() {
            return true;
        }
        self.terms
            .iter()
            .zip(&self.raw_terms)
            .all(|(matcher, raw)| {
                matcher.matches_ci(&app.name)
                    || matcher.matches_ci(&app.manager)
                    || (app.is_orphan && raw.len() >= 3 && "orphan".starts_with(raw.as_str()))
                    || app.packages.iter().any(|p| {
                        matcher.matches_ci(&p.canonical_id)
                            || matcher.matches_ci(&p.display_name)
                            || p.extra_identifiers.iter().any(|id| matcher.matches_ci(id))
                    })
                    || app.artifacts.iter().any(|a| {
                        if raw.contains('/') {
                            matcher.matches_ci(&a.path.to_string_lossy())
                        } else {
                            a.path
                                .file_name()
                                .map(|f| f.to_string_lossy())
                                .is_some_and(|fname| matcher.matches_ci(&fname))
                        }
                    })
            })
    }

    pub(in crate::ui::tui::model) fn matches_artifact(
        &self,
        art: &Artifact,
        fs_tree: Option<&FsNode>,
        path_kind: impl Fn(&std::path::Path) -> super::super::PathKind,
        deep: bool,
    ) -> bool {
        if !self
            .size_filters
            .iter()
            .all(|(c, t)| c.check(art.size_bytes, *t))
        {
            return false;
        }
        for tf in &self.type_filters {
            let ok = match tf {
                TypeFilter::Cache => art.category == ArtifactCategory::Cache,
                TypeFilter::Category(cat) => art.category == *cat,
                TypeFilter::Dir => path_kind(&art.path) == super::super::PathKind::Dir,
                TypeFilter::File => path_kind(&art.path) == super::super::PathKind::File,
                TypeFilter::Symlink => path_kind(&art.path) == super::super::PathKind::Symlink,
                _ => false,
            };
            if !ok {
                return false;
            }
        }
        if self.terms.is_empty() {
            return true;
        }
        let path_str = art.path.to_string_lossy();
        let cat_str = art.category.label();
        if self
            .terms
            .iter()
            .all(|m| m.matches_ci(&path_str) || m.matches_ci(cat_str) || m.matches_ci(&art.reason))
        {
            return true;
        }
        if deep
            && let Some(tree) = fs_tree
            && let Some(node) = TuiState::lookup_fs_node(tree, &art.path)
        {
            return subtree_matches_all_terms(node, &self.terms);
        }
        false
    }

    pub(in crate::ui::tui::model) fn matches_trash(&self, item: &TrashItem) -> bool {
        if !self
            .size_filters
            .iter()
            .all(|(c, t)| c.check(item.size_bytes, *t))
        {
            return false;
        }
        for tf in &self.type_filters {
            let ok = match tf {
                TypeFilter::Dir => item.is_dir,
                TypeFilter::File => !item.is_dir && !item.is_symlink,
                TypeFilter::Symlink => item.is_symlink,
                _ => false,
            };
            if !ok {
                return false;
            }
        }
        if self.terms.is_empty() {
            return true;
        }
        let orig_str = item.original_path.to_string_lossy();
        self.terms
            .iter()
            .all(|m| m.matches_ci(&item.id) || m.matches_ci(&orig_str))
    }

    pub(in crate::ui::tui::model) fn matches_backup(&self, b: &BackupSummary) -> bool {
        if !self
            .size_filters
            .iter()
            .all(|(c, t)| c.check(b.archive_size_bytes, *t))
        {
            return false;
        }
        if !self.type_filters.is_empty() {
            return false;
        }
        if self.terms.is_empty() {
            return true;
        }
        self.terms
            .iter()
            .all(|m| m.matches_ci(&b.target) || m.matches_ci(&b.file_name))
    }

    pub(in crate::ui::tui::model) fn matches_health(&self, h: &HealthEntry) -> bool {
        if !self
            .size_filters
            .iter()
            .all(|(c, t)| c.check(h.size_bytes, *t))
        {
            return false;
        }
        for tf in &self.type_filters {
            let ok = match tf {
                TypeFilter::Symlink => h.kind == HealthKind::DeadSymlink,
                TypeFilter::Orphan => matches!(
                    h.kind,
                    HealthKind::ManagerOrphan { .. } | HealthKind::OrphanResidual
                ),
                TypeFilter::Mime => matches!(h.kind, HealthKind::BrokenMimeapp { .. }),
                TypeFilter::Category(ArtifactCategory::Desktop) => {
                    h.kind == HealthKind::BrokenDesktop
                }
                TypeFilter::Category(ArtifactCategory::Systemd) => {
                    h.kind == HealthKind::BrokenSystemd
                }
                TypeFilter::Manager(mgr) => matches!(
                    &h.kind,
                    HealthKind::ManagerOrphan { manager, .. } if manager.eq_ignore_ascii_case(mgr)
                ),
                _ => false,
            };
            if !ok {
                return false;
            }
        }
        if self.terms.is_empty() {
            return true;
        }
        let badge = h.kind.badge();
        self.terms
            .iter()
            .all(|m| m.matches_ci(&h.label) || m.matches_ci(&h.reason) || m.matches_ci(badge))
    }
}
