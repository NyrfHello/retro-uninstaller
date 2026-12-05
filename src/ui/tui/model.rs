use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::collections::BTreeSet;
use std::path::PathBuf;

use crate::config::{Config, ThemeName};
use crate::disktree::size::path_size;
use crate::paths::SystemPaths;
use crate::pkgmanager::should_query_system_owner;
use crate::process::{RunningProcess, is_direct_process_match};
use crate::safety::SafetyGuard;
use crate::scanner::health::{HealthItem, HealthKind, HealthTarget};
use crate::scanner::references::{ConfigReference, scan_config_references};
use crate::scanner::reverse::{PathRelations, scan_path_references};
use crate::scanner::{Artifact, ArtifactCategory, ScanQuery};
use crate::ui::theme::Palette;
use crate::ui::tui::scanner_bg::{
    AppFootprint, AppsScanProgress, FsNode, HealthScanProgress, ScanProgress,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingItem {
    AutoBackup,
    Theme,
    ConfirmPrompt,
    SizeMode,
    ShowHidden,
    DirsFirst,
    ShowCounts,
    ShowMtime,
    GraphMode,
}

pub const SETTING_ITEMS: [SettingItem; 9] = [
    SettingItem::AutoBackup,
    SettingItem::Theme,
    SettingItem::ConfirmPrompt,
    SettingItem::SizeMode,
    SettingItem::ShowHidden,
    SettingItem::DirsFirst,
    SettingItem::ShowCounts,
    SettingItem::ShowMtime,
    SettingItem::GraphMode,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewTab {
    Files,
    Apps,
    Health,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortField {
    Size,
    Name,
    Items,
    Mtime,
}

impl SortField {
    pub fn label(self) -> &'static str {
        match self {
            Self::Size => "Size",
            Self::Name => "Name",
            Self::Items => "Items",
            Self::Mtime => "Mtime",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortOrder {
    Desc,
    Asc,
}

impl SortOrder {
    pub fn arrow(self) -> &'static str {
        match self {
            Self::Desc => "↓",
            Self::Asc => "↑",
        }
    }

    pub fn flipped(self) -> Self {
        match self {
            Self::Desc => Self::Asc,
            Self::Asc => Self::Desc,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SizeMode {
    DiskUsage,
    Apparent,
}

impl SizeMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::DiskUsage => "Disk",
            Self::Apparent => "Apparent",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GraphMode {
    Both,
    Bar,
    Percent,
    None,
}

#[derive(Debug, Clone)]
pub enum DisplayRow {
    Parent,
    FsChild {
        name: String,
        path: PathBuf,
        size_bytes: u64,
        item_count: u64,
        mtime_secs: u64,
        is_dir: bool,
        is_symlink: bool,
        is_hidden: bool,
        is_cache: bool,
        read_error: bool,
        marked: bool,
    },
    App {
        name: String,
        manager: String,
        is_orphan: bool,
        total_bytes: u64,
        artifact_count: usize,
        marked: bool,
    },
    AppArtifact {
        category: ArtifactCategory,
        path: PathBuf,
        size_bytes: u64,
        marked: bool,
    },
    Health {
        item: HealthItem,
        marked: bool,
    },
}

#[derive(Debug, Clone)]
pub struct ItemInfo {
    pub title: String,
    pub path: String,
    pub apparent_size: u64,
    pub disk_usage: u64,
    pub item_count: u64,
    pub mtime_secs: u64,
    pub kind: String,
    pub safelist_status: String,
    pub relations: Option<PathRelations>,
}

#[derive(Debug, Clone)]
pub enum Popup {
    None,
    Help,
    Info(ItemInfo),
    ConfirmDelete {
        title: String,
        targets: Vec<PathBuf>,
        total_bytes: u64,
        confirm_yes: bool,
    },
    ConfirmPurgeApp {
        app: AppFootprint,
        confirm_yes: bool,
        purge_native: bool,
        running_procs: Vec<RunningProcess>,
        stop_running: bool,
        references: Vec<ConfigReference>,
    },
    ConfirmHealthSweep {
        items: Vec<HealthItem>,
        fs_total_bytes: u64,
        pkg_count: usize,
        confirm_yes: bool,
    },
    Notice {
        title: String,
        message: String,
        is_error: bool,
    },
    Settings {
        cursor: usize,
    },
}

#[derive(Debug, Clone)]
pub enum TuiEffect {
    None,
    Quit,
    CancelScan,
    StartFsScan(PathBuf),
    StartAppsScan,
    StartHealthScan,
    InspectPathOwner(PathBuf),
    PreparePurgeApp {
        app_name: String,
    },
    ExecuteDelete {
        targets: Vec<PathBuf>,
        label: String,
        backup: bool,
    },
    ExecuteHealthSweep {
        items: Vec<HealthItem>,
        backup: bool,
    },
    ExecutePurgeApp {
        app: AppFootprint,
        backup: bool,
        purge_native: bool,
        stop_procs: Vec<RunningProcess>,
        references: Vec<ConfigReference>,
    },
    SaveConfigSettings {
        auto_backup: bool,
        theme: ThemeName,
        confirm_prompt: bool,
    },
    SpawnShell(PathBuf),
}

pub struct TuiState {
    pub active_tab: ViewTab,
    pub scan_root: PathBuf,
    pub fs_tree: Option<FsNode>,
    pub fs_trail: Vec<PathBuf>,
    pub fs_cursor_history: Vec<usize>,
    pub fs_scanning: bool,
    pub fs_progress: ScanProgress,
    pub apps: Vec<AppFootprint>,
    pub selected_app_name: Option<String>,
    pub apps_cursor_saved: usize,
    pub apps_artifact_cursor_saved: usize,
    pub apps_return_root: Option<PathBuf>,
    pub apps_scanning: bool,
    pub apps_loaded: bool,
    pub apps_progress: AppsScanProgress,
    pub health_items: Vec<HealthItem>,
    pub health_prev_tab: ViewTab,
    pub health_prev_cursor: usize,
    pub health_return_active: bool,
    pub health_cursor_saved: usize,
    pub health_scanning: bool,
    pub health_loaded: bool,
    pub health_progress: Option<HealthScanProgress>,
    pub cursor: usize,
    pub sort_field: SortField,
    pub sort_order: SortOrder,
    pub size_mode: SizeMode,
    pub graph_mode: GraphMode,
    pub dirs_first: bool,
    pub show_counts: bool,
    pub show_mtime: bool,
    pub show_hidden: bool,
    pub auto_backup: bool,
    pub theme: ThemeName,
    pub confirm_prompt: bool,
    pub marked: BTreeSet<PathBuf>,
    pub marked_health: BTreeSet<String>,
    pub filter_active: bool,
    pub filter_query: String,
    pub popup: Popup,
    pub status_msg: String,
    pub paths: SystemPaths,
    pub spinner_tick: usize,
}

impl TuiState {
    pub fn new(
        scan_root: PathBuf,
        initial_tab: ViewTab,
        auto_backup: bool,
        paths: SystemPaths,
    ) -> Self {
        Self {
            active_tab: initial_tab,
            scan_root,
            fs_tree: None,
            fs_trail: Vec::new(),
            fs_cursor_history: Vec::new(),
            fs_scanning: initial_tab == ViewTab::Files,
            fs_progress: ScanProgress::default(),
            apps: Vec::new(),
            selected_app_name: None,
            apps_cursor_saved: 0,
            apps_artifact_cursor_saved: 0,
            apps_return_root: None,
            apps_scanning: initial_tab == ViewTab::Apps,
            apps_loaded: false,
            apps_progress: AppsScanProgress::default(),
            health_items: Vec::new(),
            health_prev_tab: if initial_tab == ViewTab::Files {
                ViewTab::Files
            } else {
                ViewTab::Apps
            },
            health_prev_cursor: 0,
            health_return_active: false,
            health_cursor_saved: 0,
            health_scanning: initial_tab == ViewTab::Health,
            health_loaded: false,
            health_progress: None,
            cursor: 0,
            sort_field: SortField::Size,
            sort_order: SortOrder::Desc,
            size_mode: SizeMode::DiskUsage,
            graph_mode: GraphMode::Both,
            dirs_first: false,
            show_counts: true,
            show_mtime: false,
            show_hidden: true,
            auto_backup,
            theme: ThemeName::RetroGreen,
            confirm_prompt: true,
            marked: BTreeSet::new(),
            marked_health: BTreeSet::new(),
            filter_active: false,
            filter_query: String::new(),
            popup: Popup::None,
            status_msg: String::new(),
            paths,
            spinner_tick: 0,
        }
    }

    pub fn apply_config(&mut self, config: &Config, palette: Palette) {
        self.theme = palette.theme;
        self.confirm_prompt = config.general.confirm_prompt;
    }

    pub fn setting_display(&self, item: SettingItem) -> (&'static str, String, bool) {
        let bool_label = |b: bool| {
            if b {
                "ON".to_string()
            } else {
                "OFF".to_string()
            }
        };
        match item {
            SettingItem::AutoBackup => (
                "Rollback backup on delete",
                bool_label(self.auto_backup),
                true,
            ),
            SettingItem::Theme => (
                "Color theme (live)",
                theme_label(self.theme).to_string(),
                true,
            ),
            SettingItem::ConfirmPrompt => (
                "CLI delete confirmations",
                bool_label(self.confirm_prompt),
                true,
            ),
            SettingItem::SizeMode => (
                "Size display unit",
                self.size_mode.label().to_string(),
                false,
            ),
            SettingItem::ShowHidden => {
                ("Show hidden dotfiles", bool_label(self.show_hidden), false)
            }
            SettingItem::DirsFirst => (
                "Directories before files",
                bool_label(self.dirs_first),
                false,
            ),
            SettingItem::ShowCounts => ("Show item counts", bool_label(self.show_counts), false),
            SettingItem::ShowMtime => ("Show modified times", bool_label(self.show_mtime), false),
            SettingItem::GraphMode => (
                "Usage graph display",
                graph_mode_label(self.graph_mode).to_string(),
                false,
            ),
        }
    }

    fn apply_setting_step(&mut self, item: SettingItem, forward: bool) -> TuiEffect {
        match item {
            SettingItem::AutoBackup => {
                self.auto_backup = !self.auto_backup;
                self.save_config_effect()
            }
            SettingItem::Theme => {
                self.theme = cycle_theme(self.theme, forward);
                self.save_config_effect()
            }
            SettingItem::ConfirmPrompt => {
                self.confirm_prompt = !self.confirm_prompt;
                self.save_config_effect()
            }
            SettingItem::SizeMode => {
                self.size_mode = match self.size_mode {
                    SizeMode::DiskUsage => SizeMode::Apparent,
                    SizeMode::Apparent => SizeMode::DiskUsage,
                };
                self.clamp_cursor();
                TuiEffect::None
            }
            SettingItem::ShowHidden => {
                self.show_hidden = !self.show_hidden;
                self.clamp_cursor();
                TuiEffect::None
            }
            SettingItem::DirsFirst => {
                self.dirs_first = !self.dirs_first;
                self.clamp_cursor();
                TuiEffect::None
            }
            SettingItem::ShowCounts => {
                self.show_counts = !self.show_counts;
                TuiEffect::None
            }
            SettingItem::ShowMtime => {
                self.show_mtime = !self.show_mtime;
                TuiEffect::None
            }
            SettingItem::GraphMode => {
                self.graph_mode = cycle_graph_mode(self.graph_mode, forward);
                TuiEffect::None
            }
        }
    }

    fn save_config_effect(&self) -> TuiEffect {
        TuiEffect::SaveConfigSettings {
            auto_backup: self.auto_backup,
            theme: self.theme,
            confirm_prompt: self.confirm_prompt,
        }
    }

    fn node_size(&self, node: &FsNode) -> u64 {
        match self.size_mode {
            SizeMode::DiskUsage => node.disk_usage,
            SizeMode::Apparent => node.apparent_size,
        }
    }

    fn lookup_fs_node<'a>(node: &'a FsNode, target: &PathBuf) -> Option<&'a FsNode> {
        if &node.path == target {
            return Some(node);
        }
        if target.starts_with(&node.path) {
            for child in &node.children {
                if let Some(found) = Self::lookup_fs_node(child, target) {
                    return Some(found);
                }
            }
        }
        None
    }

    fn size_for_path(&self, path: &PathBuf) -> u64 {
        if let Some(ref tree) = self.fs_tree
            && let Some(node) = Self::lookup_fs_node(tree, path)
        {
            return self.node_size(node);
        }
        for app in &self.apps {
            if let Some(art) = app.artifacts.iter().find(|a| &a.path == path) {
                return art.size_bytes;
            }
        }
        path_size(path)
    }

    pub fn current_fs_node(&self) -> Option<&FsNode> {
        let mut cur = self.fs_tree.as_ref()?;
        for p in &self.fs_trail {
            cur = cur.children.iter().find(|c| &c.path == p)?;
        }
        Some(cur)
    }

    pub fn current_dir_path(&self) -> PathBuf {
        self.current_fs_node()
            .map(|n| n.path.clone())
            .unwrap_or_else(|| self.scan_root.clone())
    }

    pub fn current_total_bytes(&self) -> u64 {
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
            ViewTab::Health => self
                .health_items
                .iter()
                .fold(0u64, |acc, i| acc.saturating_add(i.size_bytes)),
        }
    }

    pub fn current_apparent_bytes(&self) -> u64 {
        match self.active_tab {
            ViewTab::Files => self.current_fs_node().map(|n| n.apparent_size).unwrap_or(0),
            ViewTab::Apps | ViewTab::Health => self.current_total_bytes(),
        }
    }

    pub fn current_item_count(&self) -> u64 {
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
            ViewTab::Health => self.health_items.len() as u64,
        }
    }

    fn filtered_fs_children<'a>(
        node: &'a FsNode,
        show_hidden: bool,
        filter_lower: &'a str,
    ) -> impl Iterator<Item = &'a FsNode> {
        node.children
            .iter()
            .filter(move |c| show_hidden || !c.is_hidden)
            .filter(move |c| {
                filter_lower.is_empty() || c.name.to_ascii_lowercase().contains(filter_lower)
            })
    }

    fn filtered_app_artifacts<'a>(
        app: &'a AppFootprint,
        filter_lower: &'a str,
    ) -> impl Iterator<Item = &'a Artifact> {
        app.artifacts.iter().filter(move |a| {
            filter_lower.is_empty()
                || a.path
                    .to_string_lossy()
                    .to_ascii_lowercase()
                    .contains(filter_lower)
        })
    }

    fn filtered_apps<'a>(
        apps: &'a [AppFootprint],
        filter_lower: &'a str,
    ) -> impl Iterator<Item = &'a AppFootprint> {
        apps.iter().filter(move |a| {
            filter_lower.is_empty() || a.name.to_ascii_lowercase().contains(filter_lower)
        })
    }

    fn filtered_health<'a>(
        &'a self,
        filter_lower: &'a str,
    ) -> impl Iterator<Item = &'a HealthItem> {
        self.health_items.iter().filter(move |item| {
            filter_lower.is_empty()
                || item
                    .display_name
                    .to_ascii_lowercase()
                    .contains(filter_lower)
                || item.reason.to_ascii_lowercase().contains(filter_lower)
                || item
                    .kind
                    .label()
                    .to_ascii_lowercase()
                    .contains(filter_lower)
                || match &item.target {
                    HealthTarget::Path(p) => p
                        .to_string_lossy()
                        .to_ascii_lowercase()
                        .contains(filter_lower),
                    HealthTarget::Package { manager, name } => {
                        manager.to_ascii_lowercase().contains(filter_lower)
                            || name.to_ascii_lowercase().contains(filter_lower)
                    }
                }
        })
    }

    /// Counts currently visible rows without allocating or sorting.
    pub fn visible_row_count(&self) -> usize {
        let filter_lower = self.filter_query.trim().to_ascii_lowercase();
        match self.active_tab {
            ViewTab::Files => {
                let parent = usize::from(!self.fs_trail.is_empty());
                let Some(node) = self.current_fs_node() else {
                    return parent;
                };
                parent + Self::filtered_fs_children(node, self.show_hidden, &filter_lower).count()
            }
            ViewTab::Apps => {
                if let Some(ref app_name) = self.selected_app_name {
                    let count = self
                        .apps
                        .iter()
                        .find(|a| &a.name == app_name)
                        .map(|app| Self::filtered_app_artifacts(app, &filter_lower).count())
                        .unwrap_or(0);
                    1 + count
                } else {
                    Self::filtered_apps(&self.apps, &filter_lower).count()
                }
            }
            ViewTab::Health => self.filtered_health(&filter_lower).count(),
        }
    }

    pub fn visible_rows(&self) -> Vec<DisplayRow> {
        let filter_lower = self.filter_query.trim().to_ascii_lowercase();
        let mut rows = Vec::new();

        match self.active_tab {
            ViewTab::Files => {
                if !self.fs_trail.is_empty() {
                    rows.push(DisplayRow::Parent);
                }
                let Some(node) = self.current_fs_node() else {
                    return rows;
                };
                let mut children: Vec<&FsNode> =
                    Self::filtered_fs_children(node, self.show_hidden, &filter_lower).collect();

                children.sort_by(|a, b| {
                    if self.dirs_first && a.is_dir != b.is_dir {
                        return b.is_dir.cmp(&a.is_dir);
                    }
                    let primary = match self.sort_field {
                        SortField::Size => self.node_size(a).cmp(&self.node_size(b)),
                        SortField::Name => a
                            .name
                            .to_ascii_lowercase()
                            .cmp(&b.name.to_ascii_lowercase()),
                        SortField::Items => a.item_count.cmp(&b.item_count),
                        SortField::Mtime => a.mtime_secs.cmp(&b.mtime_secs),
                    };
                    let ordered = match self.sort_order {
                        SortOrder::Asc => primary,
                        SortOrder::Desc => primary.reverse(),
                    };
                    ordered.then_with(|| a.name.cmp(&b.name))
                });

                for c in children {
                    rows.push(DisplayRow::FsChild {
                        name: c.name.clone(),
                        path: c.path.clone(),
                        size_bytes: self.node_size(c),
                        item_count: c.item_count,
                        mtime_secs: c.mtime_secs,
                        is_dir: c.is_dir,
                        is_symlink: c.is_symlink,
                        is_hidden: c.is_hidden,
                        is_cache: c.is_cache,
                        read_error: c.read_error,
                        marked: self.marked.contains(&c.path),
                    });
                }
            }
            ViewTab::Apps => {
                if let Some(ref app_name) = self.selected_app_name {
                    rows.push(DisplayRow::Parent);
                    if let Some(app) = self.apps.iter().find(|a| &a.name == app_name) {
                        let mut arts: Vec<_> =
                            Self::filtered_app_artifacts(app, &filter_lower).collect();
                        arts.sort_by(|a, b| {
                            let ord = match self.sort_field {
                                SortField::Name => a
                                    .path
                                    .to_string_lossy()
                                    .to_ascii_lowercase()
                                    .cmp(&b.path.to_string_lossy().to_ascii_lowercase()),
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
                        Self::filtered_apps(&self.apps, &filter_lower).collect();
                    list.sort_by(|a, b| {
                        let ord = match self.sort_field {
                            SortField::Name => a
                                .name
                                .to_ascii_lowercase()
                                .cmp(&b.name.to_ascii_lowercase()),
                            SortField::Items => a.artifacts.len().cmp(&b.artifacts.len()),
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
                            total_bytes: a.total_bytes,
                            artifact_count: a.artifacts.len(),
                            marked: false,
                        });
                    }
                }
            }
            ViewTab::Health => {
                let mut list: Vec<&HealthItem> = self.filtered_health(&filter_lower).collect();
                list.sort_by(|a, b| {
                    let ord = match self.sort_field {
                        SortField::Name => a
                            .display_name
                            .to_ascii_lowercase()
                            .cmp(&b.display_name.to_ascii_lowercase()),
                        SortField::Items | SortField::Mtime => a.kind.cmp(&b.kind),
                        SortField::Size => a.size_bytes.cmp(&b.size_bytes),
                    };
                    let directed = match self.sort_order {
                        SortOrder::Asc => ord,
                        SortOrder::Desc => ord.reverse(),
                    };
                    directed
                        .then_with(|| a.kind.cmp(&b.kind))
                        .then_with(|| a.display_name.cmp(&b.display_name))
                });
                for item in list {
                    rows.push(DisplayRow::Health {
                        item: item.clone(),
                        marked: self.marked_health.contains(&item.id),
                    });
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

    pub fn remove_deleted_paths(&mut self, deleted: &[PathBuf]) {
        for p in deleted {
            self.marked.remove(p);
        }
        if let Some(ref tree) = self.fs_tree
            && deleted.iter().any(|d| tree.path.starts_with(d))
        {
            self.fs_tree = None;
            self.fs_trail.clear();
            self.fs_cursor_history.clear();
            if self.apps_return_root.take().is_some() {
                self.active_tab = ViewTab::Apps;
            } else if self.health_return_active {
                self.health_return_active = false;
                self.active_tab = ViewTab::Health;
            }
        } else if let Some(ref mut tree) = self.fs_tree {
            prune_fs_node(tree, deleted);
        }
        while !self.fs_trail.is_empty() && self.current_fs_node().is_none() {
            self.fs_trail.pop();
        }
        for app in &mut self.apps {
            app.artifacts
                .retain(|a| !deleted.iter().any(|d| a.path.starts_with(d)));
            app.total_bytes = app
                .artifacts
                .iter()
                .fold(0u64, |acc, a| acc.saturating_add(a.size_bytes));
        }
        self.apps.retain(|a| {
            !a.artifacts.is_empty()
                || a.packages
                    .iter()
                    .any(|p| p.manager == "flatpak" || p.manager == "snap")
        });
        if let Some(ref sel) = self.selected_app_name
            && !self.apps.iter().any(|a| &a.name == sel)
        {
            self.selected_app_name = None;
        }
        self.health_items.retain(|item| match &item.target {
            HealthTarget::Path(p) => !deleted.iter().any(|d| p.starts_with(d)),
            HealthTarget::Package { .. } => true,
        });
        self.marked_health
            .retain(|id| self.health_items.iter().any(|i| &i.id == id));
        self.clamp_cursor();
    }

    pub fn apply_health_scan(&mut self, items: Vec<HealthItem>) {
        self.health_scanning = false;
        self.health_loaded = true;
        self.health_progress = None;
        self.health_items = items;
        self.marked_health
            .retain(|id| self.health_items.iter().any(|i| &i.id == id));
        self.clamp_cursor();
    }

    pub fn apply_health_scan_error(&mut self, msg: String) {
        self.health_scanning = false;
        self.health_loaded = false;
        self.health_progress = None;
        self.status_msg = format!("Health scan error: {msg}");
        self.popup = Popup::Notice {
            title: "Health Scan Failed".into(),
            message: msg,
            is_error: true,
        };
    }

    pub fn remove_swept_health_items(&mut self, swept: &[HealthItem]) {
        let swept_ids: BTreeSet<&str> = swept.iter().map(|i| i.id.as_str()).collect();
        let fs_paths: Vec<PathBuf> = swept
            .iter()
            .filter_map(|item| match &item.target {
                HealthTarget::Path(p) => Some(p.clone()),
                HealthTarget::Package { .. } => None,
            })
            .collect();
        for item in swept {
            if let HealthTarget::Package { manager, name } = &item.target {
                for app in &mut self.apps {
                    let prev_len = app.packages.len();
                    app.packages
                        .retain(|p| !(p.manager == manager && p.canonical_id == *name));
                    if app.packages.len() != prev_len && app.packages.is_empty() {
                        app.manager = "orphan".into();
                        app.is_orphan = true;
                    }
                }
                self.apps
                    .retain(|app| !app.artifacts.is_empty() || !app.packages.is_empty());
            }
        }
        self.health_items
            .retain(|i| !swept_ids.contains(i.id.as_str()));
        self.marked_health
            .retain(|id| !swept_ids.contains(id.as_str()));
        self.remove_deleted_paths(&fs_paths);
    }

    pub fn mark_app_packages_uninstalled(&mut self, app_name: &str) {
        if let Some(app) = self.apps.iter_mut().find(|a| a.name == app_name) {
            app.packages.clear();
            app.manager = "orphan".into();
            app.is_orphan = true;
        }
    }

    pub fn remove_purged_app(&mut self, app_name: &str, deleted_paths: &[PathBuf]) {
        self.remove_deleted_paths(deleted_paths);
        self.apps.retain(|a| a.name != app_name);
        if self.selected_app_name.as_deref() == Some(app_name) {
            self.selected_app_name = None;
        }
        self.clamp_cursor();
    }

    pub fn handle_key(&mut self, key: KeyEvent, guard: &SafetyGuard) -> TuiEffect {
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            return TuiEffect::Quit;
        }

        if self.fs_scanning || self.apps_scanning || self.health_scanning {
            return match key.code {
                KeyCode::Esc => TuiEffect::CancelScan,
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

        if key.modifiers.contains(KeyModifiers::CONTROL) {
            return match key.code {
                KeyCode::Char('u') => {
                    self.cursor = self.cursor.saturating_sub(10);
                    TuiEffect::None
                }
                KeyCode::Char('d') => {
                    let row_count = self.visible_row_count();
                    if row_count > 0 {
                        self.cursor = (self.cursor + 10).min(row_count - 1);
                    }
                    TuiEffect::None
                }
                _ => TuiEffect::None,
            };
        }

        match key.code {
            KeyCode::Char('q') => TuiEffect::Quit,
            KeyCode::Char('?') => {
                self.popup = Popup::Help;
                TuiEffect::None
            }
            KeyCode::Tab | KeyCode::Char('u') => self.toggle_tab(),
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
                self.cursor = self.cursor.saturating_sub(10);
                TuiEffect::None
            }
            KeyCode::PageDown => {
                let row_count = self.visible_row_count();
                if row_count > 0 {
                    self.cursor = (self.cursor + 10).min(row_count - 1);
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
            KeyCode::Char('h') => self.toggle_health(),
            KeyCode::Left | KeyCode::Backspace | KeyCode::Char('<') | KeyCode::Esc => self.go_up(),
            KeyCode::Char('~') => {
                self.apps_return_root = None;
                self.health_return_active = false;
                self.active_tab = ViewTab::Files;
                self.fs_trail.clear();
                self.fs_cursor_history.clear();
                self.marked.clear();
                self.filter_query.clear();
                self.filter_active = false;
                self.cursor = 0;
                self.scan_root = self.paths.home.clone();
                self.fs_scanning = true;
                TuiEffect::StartFsScan(self.scan_root.clone())
            }
            KeyCode::Char('/') => {
                self.filter_active = true;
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
                    let toggled = match row {
                        DisplayRow::FsChild { path, .. } | DisplayRow::AppArtifact { path, .. } => {
                            if !self.marked.remove(path) {
                                self.marked.insert(path.clone());
                            }
                            true
                        }
                        DisplayRow::Health { item, .. } => {
                            if !self.marked_health.remove(&item.id) {
                                self.marked_health.insert(item.id.clone());
                            }
                            true
                        }
                        _ => false,
                    };
                    if toggled && self.cursor + 1 < row_count {
                        self.cursor += 1;
                    }
                }
                TuiEffect::None
            }
            KeyCode::Char('S') if self.active_tab == ViewTab::Health => {
                self.toggle_health_marks(true, "safe junk");
                TuiEffect::None
            }
            KeyCode::Char('A') if self.active_tab == ViewTab::Health => {
                self.toggle_health_marks(false, "health");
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
            KeyCode::Char('T') => {
                self.prepare_trim_cache(guard);
                TuiEffect::None
            }
            KeyCode::Char('p') => {
                let rows = self.visible_rows();
                self.prepare_purge_app(&rows)
            }
            KeyCode::Char('r') => self.refresh_current(),
            KeyCode::Char('b') => TuiEffect::SpawnShell(self.current_dir_path()),
            KeyCode::Char('z') => {
                self.popup = Popup::Settings { cursor: 0 };
                TuiEffect::None
            }
            _ => TuiEffect::None,
        }
    }

    fn handle_popup_key(&mut self, key: KeyEvent) -> TuiEffect {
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
                ..
            } => match key.code {
                KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('q') => {
                    self.popup = Popup::None;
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
                KeyCode::Char('y') => {
                    let eff = TuiEffect::ExecuteDelete {
                        targets: targets.clone(),
                        label: title.clone(),
                        backup: self.auto_backup,
                    };
                    self.popup = Popup::None;
                    eff
                }
                KeyCode::Enter => {
                    if *confirm_yes {
                        let eff = TuiEffect::ExecuteDelete {
                            targets: targets.clone(),
                            label: title.clone(),
                            backup: self.auto_backup,
                        };
                        self.popup = Popup::None;
                        eff
                    } else {
                        self.popup = Popup::None;
                        TuiEffect::None
                    }
                }
                _ => TuiEffect::None,
            },
            Popup::ConfirmPurgeApp {
                app,
                confirm_yes,
                purge_native,
                running_procs,
                stop_running,
                references,
            } => match key.code {
                KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('q') => {
                    self.popup = Popup::None;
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
                KeyCode::Left
                | KeyCode::Right
                | KeyCode::Tab
                | KeyCode::Char('h')
                | KeyCode::Char('l') => {
                    *confirm_yes = !*confirm_yes;
                    TuiEffect::None
                }
                KeyCode::Char('y') => {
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
                    };
                    self.popup = Popup::None;
                    eff
                }
                KeyCode::Enter => {
                    if *confirm_yes {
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
                        };
                        self.popup = Popup::None;
                        eff
                    } else {
                        self.popup = Popup::None;
                        TuiEffect::None
                    }
                }
                _ => TuiEffect::None,
            },
            Popup::ConfirmHealthSweep {
                items, confirm_yes, ..
            } => match key.code {
                KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('q') => {
                    self.popup = Popup::None;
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
                KeyCode::Char('y') => {
                    let eff = TuiEffect::ExecuteHealthSweep {
                        items: items.clone(),
                        backup: self.auto_backup,
                    };
                    self.popup = Popup::None;
                    eff
                }
                KeyCode::Enter => {
                    if *confirm_yes {
                        let eff = TuiEffect::ExecuteHealthSweep {
                            items: items.clone(),
                            backup: self.auto_backup,
                        };
                        self.popup = Popup::None;
                        eff
                    } else {
                        self.popup = Popup::None;
                        TuiEffect::None
                    }
                }
                _ => TuiEffect::None,
            },
        }
    }

    fn handle_filter_key(&mut self, key: KeyEvent) -> TuiEffect {
        match key.code {
            KeyCode::Esc => {
                self.filter_query.clear();
                self.filter_active = false;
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
            KeyCode::Char(ch) => {
                self.filter_query.push(ch);
                self.clamp_cursor();
            }
            _ => {}
        }
        TuiEffect::None
    }

    fn toggle_health_marks(&mut self, only_safe: bool, label: &str) {
        let filter_lower = self.filter_query.trim().to_ascii_lowercase();
        let target_ids: Vec<String> = self
            .filtered_health(&filter_lower)
            .filter(|item| !only_safe || item.kind.is_safe_default())
            .map(|item| item.id.clone())
            .collect();
        if target_ids.is_empty() {
            self.status_msg = format!("No matching {label} items in current Health view");
            return;
        }
        let all_marked = target_ids.iter().all(|id| self.marked_health.contains(id));
        if all_marked {
            for id in &target_ids {
                self.marked_health.remove(id);
            }
            self.status_msg = format!("Unmarked {} {label} item(s)", target_ids.len());
        } else {
            for id in &target_ids {
                self.marked_health.insert(id.clone());
            }
            self.status_msg = format!("Marked {} {label} item(s)", target_ids.len());
        }
    }

    fn toggle_health(&mut self) -> TuiEffect {
        if self.active_tab == ViewTab::Health {
            return self.close_health();
        }
        self.health_prev_tab = self.active_tab;
        self.health_prev_cursor = self.cursor;
        self.health_return_active = false;
        self.filter_query.clear();
        self.filter_active = false;
        self.cursor = 0;
        self.active_tab = ViewTab::Health;
        if !self.health_loaded && !self.health_scanning {
            self.health_scanning = true;
            self.health_progress = None;
            return TuiEffect::StartHealthScan;
        }
        self.clamp_cursor();
        TuiEffect::None
    }

    fn close_health(&mut self) -> TuiEffect {
        let target_tab = if self.health_prev_tab == ViewTab::Health {
            ViewTab::Apps
        } else {
            self.health_prev_tab
        };
        self.health_return_active = false;
        self.filter_query.clear();
        self.filter_active = false;
        self.active_tab = target_tab;
        self.cursor = self.health_prev_cursor;
        self.clamp_cursor();
        match target_tab {
            ViewTab::Files if self.fs_tree.is_none() && !self.fs_scanning => {
                self.fs_scanning = true;
                TuiEffect::StartFsScan(self.scan_root.clone())
            }
            ViewTab::Apps if !self.apps_loaded && !self.apps_scanning => {
                self.apps_scanning = true;
                TuiEffect::StartAppsScan
            }
            _ => TuiEffect::None,
        }
    }

    fn toggle_tab(&mut self) -> TuiEffect {
        self.apps_return_root = None;
        self.health_return_active = false;
        self.marked.clear();
        self.filter_query.clear();
        self.filter_active = false;
        self.cursor = 0;
        let next_tab = match self.active_tab {
            ViewTab::Apps => ViewTab::Files,
            ViewTab::Files => ViewTab::Apps,
            ViewTab::Health => match self.health_prev_tab {
                ViewTab::Apps => ViewTab::Files,
                _ => ViewTab::Apps,
            },
        };
        self.active_tab = next_tab;
        match next_tab {
            ViewTab::Files => {
                if self.fs_tree.is_none() && !self.fs_scanning {
                    self.fs_scanning = true;
                    return TuiEffect::StartFsScan(self.scan_root.clone());
                }
            }
            ViewTab::Apps => {
                if !self.apps_loaded && !self.apps_scanning {
                    self.apps_scanning = true;
                    return TuiEffect::StartAppsScan;
                }
            }
            ViewTab::Health => {}
        }
        TuiEffect::None
    }

    fn toggle_sort(&mut self, field: SortField, default_order: SortOrder) {
        if self.sort_field == field {
            self.sort_order = self.sort_order.flipped();
        } else {
            self.sort_field = field;
            self.sort_order = default_order;
        }
        self.clamp_cursor();
    }

    fn enter_selected(&mut self, rows: &[DisplayRow], guard: &SafetyGuard) -> TuiEffect {
        let Some(row) = rows.get(self.cursor) else {
            return TuiEffect::None;
        };
        match row {
            DisplayRow::Parent => self.go_up(),
            DisplayRow::FsChild { path, is_dir, .. } => {
                if *is_dir {
                    self.fs_cursor_history.push(self.cursor);
                    self.fs_trail.push(path.clone());
                    self.filter_query.clear();
                    self.filter_active = false;
                    self.cursor = 0;
                }
                TuiEffect::None
            }
            DisplayRow::App { name, .. } => {
                self.apps_cursor_saved = self.cursor;
                self.selected_app_name = Some(name.clone());
                self.marked.clear();
                self.filter_query.clear();
                self.filter_active = false;
                self.cursor = 0;
                TuiEffect::None
            }
            DisplayRow::AppArtifact { path, .. } => {
                if path.is_dir() {
                    self.apps_artifact_cursor_saved = self.cursor;
                    self.apps_return_root = Some(path.clone());
                    self.health_return_active = false;
                    self.active_tab = ViewTab::Files;
                    self.fs_trail.clear();
                    self.fs_cursor_history.clear();
                    self.marked.clear();
                    self.filter_query.clear();
                    self.filter_active = false;
                    self.cursor = 0;
                    self.scan_root = path.clone();
                    self.fs_scanning = true;
                    return TuiEffect::StartFsScan(path.clone());
                }
                TuiEffect::None
            }
            DisplayRow::Health { item, .. } => {
                if let HealthTarget::Path(path) = &item.target
                    && path.is_dir()
                {
                    self.apps_return_root = None;
                    self.health_return_active = true;
                    self.health_cursor_saved = self.cursor;
                    self.active_tab = ViewTab::Files;
                    self.fs_trail.clear();
                    self.fs_cursor_history.clear();
                    self.marked.clear();
                    self.filter_query.clear();
                    self.filter_active = false;
                    self.cursor = 0;
                    self.scan_root = path.clone();
                    self.fs_scanning = true;
                    return TuiEffect::StartFsScan(path.clone());
                }
                self.open_info(rows, guard)
            }
        }
    }

    fn go_up(&mut self) -> TuiEffect {
        self.filter_query.clear();
        self.filter_active = false;
        match self.active_tab {
            ViewTab::Files => {
                if self.fs_trail.pop().is_some() {
                    self.cursor = self.fs_cursor_history.pop().unwrap_or(0);
                    self.clamp_cursor();
                } else if self
                    .apps_return_root
                    .as_ref()
                    .is_some_and(|root| root == &self.scan_root)
                {
                    self.apps_return_root = None;
                    self.active_tab = ViewTab::Apps;
                    self.marked.clear();
                    self.cursor = self.apps_artifact_cursor_saved;
                    self.clamp_cursor();
                } else if self.health_return_active {
                    self.health_return_active = false;
                    self.active_tab = ViewTab::Health;
                    self.marked.clear();
                    self.cursor = self.health_cursor_saved;
                    self.clamp_cursor();
                } else if let Some(parent) = self.scan_root.parent().map(|p| p.to_path_buf())
                    && parent != self.scan_root
                {
                    self.scan_root = parent;
                    self.fs_trail.clear();
                    self.fs_cursor_history.clear();
                    self.marked.clear();
                    self.cursor = 0;
                    self.fs_scanning = true;
                    return TuiEffect::StartFsScan(self.scan_root.clone());
                }
            }
            ViewTab::Apps => {
                if self.selected_app_name.take().is_some() {
                    self.marked.clear();
                    self.cursor = self.apps_cursor_saved;
                    self.clamp_cursor();
                }
            }
            ViewTab::Health => return self.close_health(),
        }
        TuiEffect::None
    }

    fn refresh_current(&mut self) -> TuiEffect {
        match self.active_tab {
            ViewTab::Files => {
                self.fs_scanning = true;
                TuiEffect::StartFsScan(self.scan_root.clone())
            }
            ViewTab::Apps => {
                self.apps_scanning = true;
                TuiEffect::StartAppsScan
            }
            ViewTab::Health => {
                self.marked_health.clear();
                self.health_scanning = true;
                self.health_progress = None;
                TuiEffect::StartHealthScan
            }
        }
    }

    fn open_path_info(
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

    fn open_info(&mut self, rows: &[DisplayRow], guard: &SafetyGuard) -> TuiEffect {
        let Some(row) = rows.get(self.cursor) else {
            return TuiEffect::None;
        };
        match row {
            DisplayRow::FsChild { path, .. } => {
                if let Some(node) = self
                    .current_fs_node()
                    .and_then(|cur| cur.children.iter().find(|c| &c.path == path))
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
                self.popup = Popup::Info(ItemInfo {
                    title: name.clone(),
                    path: format!("Manager: {manager}"),
                    apparent_size: *total_bytes,
                    disk_usage: *total_bytes,
                    item_count: *artifact_count as u64,
                    mtime_secs: 0,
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
                let info = ItemInfo {
                    title: target_path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default(),
                    path: String::new(),
                    apparent_size: *size_bytes,
                    disk_usage: *size_bytes,
                    item_count: 1,
                    mtime_secs: 0,
                    kind: category.label().to_string(),
                    safelist_status: String::new(),
                    relations: None,
                };
                return self.open_path_info(info, &target_path, guard);
            }
            DisplayRow::Health { item, .. } => match &item.target {
                HealthTarget::Path(path) => {
                    let info = ItemInfo {
                        title: item.display_name.clone(),
                        path: String::new(),
                        apparent_size: item.size_bytes,
                        disk_usage: item.size_bytes,
                        item_count: 1,
                        mtime_secs: 0,
                        kind: format!("{} — {}", item.kind.label(), item.reason),
                        safelist_status: String::new(),
                        relations: None,
                    };
                    return self.open_path_info(info, path, guard);
                }
                HealthTarget::Package { manager, name } => {
                    self.popup = Popup::Info(ItemInfo {
                        title: name.clone(),
                        path: format!("Package manager: {manager}"),
                        apparent_size: item.size_bytes,
                        disk_usage: item.size_bytes,
                        item_count: 1,
                        mtime_secs: 0,
                        kind: format!("{} — {}", item.kind.label(), item.reason),
                        safelist_status: "Uninstall via native package manager when swept".into(),
                        relations: None,
                    });
                }
            },
            DisplayRow::Parent => {}
        }
        TuiEffect::None
    }

    fn open_health_sweep_confirm(
        &mut self,
        items: Vec<HealthItem>,
        guard: &SafetyGuard,
    ) -> TuiEffect {
        let mut fs_total_bytes = 0u64;
        let mut pkg_count = 0usize;
        for item in &items {
            match &item.target {
                HealthTarget::Path(path) => {
                    if let Err(err) = guard.check_deletable(path) {
                        self.popup = Popup::Notice {
                            title: "Safety Guardrail Blocked".into(),
                            message: err.to_string(),
                            is_error: true,
                        };
                        return TuiEffect::None;
                    }
                    fs_total_bytes = fs_total_bytes.saturating_add(item.size_bytes);
                }
                HealthTarget::Package { .. } => {
                    pkg_count += 1;
                }
            }
        }
        self.popup = Popup::ConfirmHealthSweep {
            items,
            fs_total_bytes,
            pkg_count,
            confirm_yes: false,
        };
        TuiEffect::None
    }

    fn prepare_delete(&mut self, rows: &[DisplayRow], guard: &SafetyGuard) -> TuiEffect {
        if self.active_tab == ViewTab::Health {
            let items: Vec<HealthItem> = if !self.marked_health.is_empty() {
                rows.iter()
                    .filter_map(|r| match r {
                        DisplayRow::Health { item, marked: true } => Some(item.clone()),
                        _ => None,
                    })
                    .chain(
                        self.health_items
                            .iter()
                            .filter(|i| {
                                self.marked_health.contains(&i.id)
                                    && !rows.iter().any(|r| {
                                        matches!(r, DisplayRow::Health { item, .. } if item.id == i.id)
                                    })
                            })
                            .cloned(),
                    )
                    .collect()
            } else if let Some(DisplayRow::Health { item, .. }) = rows.get(self.cursor) {
                vec![item.clone()]
            } else {
                Vec::new()
            };
            if items.is_empty() {
                return TuiEffect::None;
            }
            return self.open_health_sweep_confirm(items, guard);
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
                };
                TuiEffect::None
            }
            DisplayRow::App { .. } => self.prepare_purge_app(rows),
            DisplayRow::Health { item, .. } => {
                self.open_health_sweep_confirm(vec![item.clone()], guard)
            }
            DisplayRow::Parent => TuiEffect::None,
        }
    }

    fn prepare_trim_cache(&mut self, guard: &SafetyGuard) {
        if self.active_tab == ViewTab::Health {
            let filter_lower = self.filter_query.trim().to_ascii_lowercase();
            let caches: Vec<HealthItem> = self
                .filtered_health(&filter_lower)
                .filter(|item| match &item.target {
                    HealthTarget::Path(p) => {
                        guard.check_deletable(p).is_ok()
                            && (item.kind == HealthKind::JunkCache
                                || (item.kind == HealthKind::OrphanResidual
                                    && p.starts_with(&self.paths.cache_dir)))
                    }
                    HealthTarget::Package { .. } => false,
                })
                .cloned()
                .collect();
            if caches.is_empty() {
                self.popup = Popup::Notice {
                    title: "Trim Cache".into(),
                    message: "No safe cache directories found in Health scan.".into(),
                    is_error: false,
                };
            } else {
                self.open_health_sweep_confirm(caches, guard);
            }
            return;
        }
        let mut caches = Vec::new();
        let mut total = 0u64;

        match self.active_tab {
            ViewTab::Files => {
                let Some(node) = self.current_fs_node() else {
                    return;
                };
                collect_cache_fs_nodes(node, self.size_mode, guard, &mut caches, &mut total);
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
            ViewTab::Health => {}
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
        };
    }

    fn prepare_purge_app(&mut self, rows: &[DisplayRow]) -> TuiEffect {
        if self.active_tab != ViewTab::Apps {
            return TuiEffect::None;
        }
        let app_name_opt = if let Some(ref selected) = self.selected_app_name {
            Some(selected.clone())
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
        if let Some(app) = self.apps.iter().find(|a| a.name == app_name) {
            let query = ScanQuery::from_packages(&app.name, &app.packages);
            let references = scan_config_references(&query, &self.paths);
            let direct_procs: Vec<RunningProcess> = running_procs
                .into_iter()
                .filter(|p| is_direct_process_match(p, &query.terms))
                .collect();
            self.popup = Popup::ConfirmPurgeApp {
                app: app.clone(),
                confirm_yes: false,
                purge_native: false,
                running_procs: direct_procs,
                stop_running: false,
                references,
            };
        }
    }
}

fn theme_label(theme: ThemeName) -> &'static str {
    match theme {
        ThemeName::RetroGreen => "retro-green",
        ThemeName::Amber => "amber",
        ThemeName::Cyber => "cyber",
        ThemeName::Plain => "plain",
    }
}

fn cycle_option<T: Copy + PartialEq>(order: &[T], current: T, forward: bool) -> T {
    let idx = order.iter().position(|item| *item == current).unwrap_or(0);
    let next = if forward {
        (idx + 1) % order.len()
    } else {
        (idx + order.len() - 1) % order.len()
    };
    order[next]
}

fn cycle_theme(theme: ThemeName, forward: bool) -> ThemeName {
    cycle_option(
        &[
            ThemeName::RetroGreen,
            ThemeName::Amber,
            ThemeName::Cyber,
            ThemeName::Plain,
        ],
        theme,
        forward,
    )
}

fn graph_mode_label(mode: GraphMode) -> &'static str {
    match mode {
        GraphMode::Both => "Bar+Pct",
        GraphMode::Bar => "Bar",
        GraphMode::Percent => "Percent",
        GraphMode::None => "Off",
    }
}

fn cycle_graph_mode(mode: GraphMode, forward: bool) -> GraphMode {
    cycle_option(
        &[
            GraphMode::Both,
            GraphMode::Bar,
            GraphMode::Percent,
            GraphMode::None,
        ],
        mode,
        forward,
    )
}

fn collect_cache_fs_nodes(
    node: &FsNode,
    size_mode: SizeMode,
    guard: &SafetyGuard,
    out: &mut Vec<PathBuf>,
    total: &mut u64,
) {
    if node.is_dir && node.is_cache && guard.check_deletable(&node.path).is_ok() {
        out.push(node.path.clone());
        let sz = match size_mode {
            SizeMode::DiskUsage => node.disk_usage,
            SizeMode::Apparent => node.apparent_size,
        };
        *total = total.saturating_add(sz);
        return;
    }
    for c in &node.children {
        collect_cache_fs_nodes(c, size_mode, guard, out, total);
    }
}

fn prune_fs_node(node: &mut FsNode, deleted: &[PathBuf]) {
    if !node.is_dir || node.children.is_empty() {
        return;
    }
    node.children.retain(|c| !deleted.contains(&c.path));
    let mut app_sum = 0u64;
    let mut disk_sum = 0u64;
    let mut item_sum = 1u64;
    let mut max_mtime = 0u64;
    for child in &mut node.children {
        prune_fs_node(child, deleted);
        app_sum = app_sum.saturating_add(child.apparent_size);
        disk_sum = disk_sum.saturating_add(child.disk_usage);
        item_sum = item_sum.saturating_add(child.item_count);
        max_mtime = max_mtime.max(child.mtime_secs);
    }
    node.apparent_size = app_sum;
    node.disk_usage = disk_sum;
    node.item_count = item_sum;
    if max_mtime > 0 {
        node.mtime_secs = max_mtime;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crossterm::event::KeyModifiers;
    use tempfile::TempDir;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn sample_tree(root: &std::path::Path) -> FsNode {
        FsNode {
            name: "root".into(),
            path: root.to_path_buf(),
            apparent_size: 4000,
            disk_usage: 4096,
            item_count: 5,
            mtime_secs: 200,
            is_dir: true,
            is_symlink: false,
            is_hidden: false,
            is_cache: false,
            read_error: false,
            children: vec![
                FsNode {
                    name: "small.txt".into(),
                    path: root.join("small.txt"),
                    apparent_size: 500,
                    disk_usage: 512,
                    item_count: 1,
                    mtime_secs: 100,
                    is_dir: false,
                    is_symlink: false,
                    is_hidden: false,
                    is_cache: false,
                    read_error: false,
                    children: vec![],
                },
                FsNode {
                    name: "sub".into(),
                    path: root.join("sub"),
                    apparent_size: 3000,
                    disk_usage: 3072,
                    item_count: 3,
                    mtime_secs: 300,
                    is_dir: true,
                    is_symlink: false,
                    is_hidden: false,
                    is_cache: false,
                    read_error: false,
                    children: vec![FsNode {
                        name: "inner.bin".into(),
                        path: root.join("sub/inner.bin"),
                        apparent_size: 3000,
                        disk_usage: 3072,
                        item_count: 1,
                        mtime_secs: 300,
                        is_dir: false,
                        is_symlink: false,
                        is_hidden: false,
                        is_cache: false,
                        read_error: false,
                        children: vec![],
                    }],
                },
                FsNode {
                    name: ".cache".into(),
                    path: root.join(".cache"),
                    apparent_size: 500,
                    disk_usage: 512,
                    item_count: 1,
                    mtime_secs: 150,
                    is_dir: true,
                    is_symlink: false,
                    is_hidden: true,
                    is_cache: true,
                    read_error: false,
                    children: vec![],
                },
            ],
        }
    }

    #[test]
    fn sorts_biggest_to_lowest_and_supports_ncdu_navigation_and_sorting_keys() {
        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let guard = SafetyGuard::new(&paths, &Config::default());
        let root = paths.home.join("work");
        let mut st = TuiState::new(root.clone(), ViewTab::Files, true, paths);
        st.fs_scanning = false;
        st.fs_tree = Some(sample_tree(&root));

        let rows = st.visible_rows();
        assert!(matches!(&rows[0], DisplayRow::FsChild { name, .. } if name == "sub"));

        st.handle_key(key(KeyCode::Char('l')), &guard);
        assert_eq!(st.fs_trail, vec![root.join("sub")]);
        let sub_rows = st.visible_rows();
        assert!(matches!(sub_rows[0], DisplayRow::Parent));
        assert!(matches!(&sub_rows[1], DisplayRow::FsChild { name, .. } if name == "inner.bin"));

        st.handle_key(key(KeyCode::Left), &guard);
        assert!(st.fs_trail.is_empty());

        st.handle_key(key(KeyCode::Char('n')), &guard);
        let by_name = st.visible_rows();
        assert!(matches!(&by_name[0], DisplayRow::FsChild { name, .. } if name == ".cache"));

        st.handle_key(key(KeyCode::Char('e')), &guard);
        let no_hidden = st.visible_rows();
        assert_eq!(no_hidden.len(), 2);
    }

    #[test]
    fn delete_key_enforces_safety_guard_and_requires_confirmation() {
        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let mut cfg = Config::default();
        cfg.safelist.protected.push("~/.ssh".into());
        let guard = SafetyGuard::new(&paths, &cfg);

        let mut st = TuiState::new(paths.home.clone(), ViewTab::Files, true, paths.clone());
        st.fs_scanning = false;
        st.fs_tree = Some(FsNode {
            name: "home".into(),
            path: paths.home.clone(),
            apparent_size: 4000,
            disk_usage: 4096,
            item_count: 3,
            mtime_secs: 100,
            is_dir: true,
            is_symlink: false,
            is_hidden: false,
            is_cache: false,
            read_error: false,
            children: vec![
                FsNode {
                    name: ".ssh".into(),
                    path: paths.home.join(".ssh"),
                    apparent_size: 2000,
                    disk_usage: 2048,
                    item_count: 1,
                    mtime_secs: 100,
                    is_dir: true,
                    is_symlink: false,
                    is_hidden: true,
                    is_cache: false,
                    read_error: false,
                    children: vec![],
                },
                FsNode {
                    name: ".config".into(),
                    path: paths.config_dir.clone(),
                    apparent_size: 2000,
                    disk_usage: 2048,
                    item_count: 1,
                    mtime_secs: 100,
                    is_dir: true,
                    is_symlink: false,
                    is_hidden: true,
                    is_cache: false,
                    read_error: false,
                    children: vec![],
                },
            ],
        });

        // First item (.config) is unprotected by default and opens confirmation
        let eff = st.handle_key(key(KeyCode::Char('d')), &guard);
        assert!(matches!(eff, TuiEffect::None));
        assert!(matches!(st.popup, Popup::ConfirmDelete { .. }));
        st.handle_key(key(KeyCode::Esc), &guard);

        // Second item (.ssh) is blocked via custom [safelist].protected
        st.handle_key(key(KeyCode::Down), &guard);
        let eff = st.handle_key(key(KeyCode::Char('d')), &guard);
        assert!(matches!(eff, TuiEffect::None));
        assert!(matches!(st.popup, Popup::Notice { is_error: true, .. }));
    }

    #[test]
    fn delete_confirmed_and_remove_deleted_paths_recalculates_sizes() {
        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let guard = SafetyGuard::new(&paths, &Config::default());
        let root = paths.config_dir.join("demo");
        let mut st = TuiState::new(root.clone(), ViewTab::Files, true, paths);
        st.fs_scanning = false;
        st.fs_tree = Some(sample_tree(&root));

        st.handle_key(key(KeyCode::Char('d')), &guard);
        assert!(matches!(
            st.popup,
            Popup::ConfirmDelete {
                confirm_yes: false,
                ..
            }
        ));
        let eff = st.handle_key(key(KeyCode::Char('y')), &guard);
        assert!(matches!(eff, TuiEffect::ExecuteDelete { .. }));

        st.remove_deleted_paths(&[root.join("sub")]);
        let tree = st.fs_tree.as_ref().unwrap();
        assert_eq!(tree.apparent_size, 1000);
        assert_eq!(tree.disk_usage, 1024);
    }

    #[test]
    fn supports_marking_tab_switch_filter_and_spawn_shell_keys() {
        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let guard = SafetyGuard::new(&paths, &Config::default());
        let root = paths.config_dir.join("demo");
        let mut st = TuiState::new(root.clone(), ViewTab::Files, true, paths);
        st.fs_scanning = false;
        st.fs_tree = Some(sample_tree(&root));

        st.handle_key(key(KeyCode::Char(' ')), &guard);
        assert!(st.marked.contains(&root.join("sub")));
        assert_eq!(st.cursor, 1);

        st.handle_key(key(KeyCode::Char('a')), &guard);
        assert_eq!(st.size_mode, SizeMode::Apparent);

        let eff = st.handle_key(key(KeyCode::Char('b')), &guard);
        assert!(matches!(eff, TuiEffect::SpawnShell(p) if p == root));

        let eff = st.handle_key(key(KeyCode::Tab), &guard);
        assert_eq!(st.active_tab, ViewTab::Apps);
        assert!(matches!(eff, TuiEffect::StartAppsScan));

        st.apps_scanning = false;
        st.apps_loaded = true;
        let health_eff = st.handle_key(key(KeyCode::Char('h')), &guard);
        assert_eq!(st.active_tab, ViewTab::Health);
        assert!(matches!(health_eff, TuiEffect::StartHealthScan));

        st.health_scanning = false;
        let back_eff = st.handle_key(key(KeyCode::Char('h')), &guard);
        assert_eq!(st.active_tab, ViewTab::Apps);
        assert!(matches!(back_eff, TuiEffect::None));
    }

    #[test]
    fn esc_during_scan_cancels_instead_of_quitting_and_ctrl_u_respects_popups() {
        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let guard = SafetyGuard::new(&paths, &Config::default());
        let root = paths.config_dir.join("demo");
        let mut st = TuiState::new(root.clone(), ViewTab::Files, true, paths);

        assert!(matches!(
            st.handle_key(key(KeyCode::Esc), &guard),
            TuiEffect::CancelScan
        ));
        assert!(matches!(
            st.handle_key(key(KeyCode::Char('q')), &guard),
            TuiEffect::Quit
        ));

        st.fs_scanning = false;
        st.fs_tree = Some(sample_tree(&root));
        st.cursor = 2;
        st.popup = Popup::Help;
        st.handle_key(
            KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL),
            &guard,
        );
        assert_eq!(st.cursor, 2);
    }

    #[test]
    fn tab_switch_clears_marked_and_root_delete_clears_fs_tree() {
        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let guard = SafetyGuard::new(&paths, &Config::default());
        let root = paths.config_dir.join("demo");
        let mut st = TuiState::new(root.clone(), ViewTab::Files, true, paths);
        st.fs_scanning = false;
        st.fs_tree = Some(sample_tree(&root));
        st.marked.insert(root.join("sub"));

        st.handle_key(key(KeyCode::Tab), &guard);
        assert!(st.marked.is_empty());

        st.remove_deleted_paths(&[root]);
        assert!(st.fs_tree.is_none());
    }

    #[test]
    fn tui_allows_deleting_files_inside_downloads_and_music() {
        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let guard = SafetyGuard::new(&paths, &Config::default());

        for folder in ["Downloads", "Music"] {
            let folder_path = paths.home.join(folder);
            let file_path = folder_path.join("big.iso");
            let mut st = TuiState::new(folder_path.clone(), ViewTab::Files, true, paths.clone());
            st.fs_scanning = false;
            st.fs_tree = Some(FsNode {
                name: folder.into(),
                path: folder_path,
                apparent_size: 4096,
                disk_usage: 4096,
                item_count: 2,
                mtime_secs: 0,
                is_dir: true,
                is_symlink: false,
                is_hidden: false,
                is_cache: false,
                read_error: false,
                children: vec![FsNode {
                    name: "big.iso".into(),
                    path: file_path.clone(),
                    apparent_size: 4096,
                    disk_usage: 4096,
                    item_count: 1,
                    mtime_secs: 0,
                    is_dir: false,
                    is_symlink: false,
                    is_hidden: false,
                    is_cache: false,
                    read_error: false,
                    children: vec![],
                }],
            });

            st.handle_key(key(KeyCode::Char('d')), &guard);
            assert!(
                matches!(st.popup, Popup::ConfirmDelete { ref targets, .. } if targets == &vec![file_path]),
                "expected ConfirmDelete for {folder}"
            );
        }
    }

    #[test]
    fn esc_in_browser_goes_up_to_parent_while_popups_still_close() {
        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let guard = SafetyGuard::new(&paths, &Config::default());
        let root = paths.home.join("work");
        let mut st = TuiState::new(root.clone(), ViewTab::Files, true, paths);
        st.fs_scanning = false;
        st.fs_tree = Some(sample_tree(&root));

        // Enter 'sub'
        st.handle_key(key(KeyCode::Enter), &guard);
        assert_eq!(st.fs_trail, vec![root.join("sub")]);

        // Open Help popup, Esc closes popup without leaving 'sub'
        st.handle_key(key(KeyCode::Char('?')), &guard);
        assert!(matches!(st.popup, Popup::Help));
        st.handle_key(key(KeyCode::Esc), &guard);
        assert!(matches!(st.popup, Popup::None));
        assert_eq!(st.fs_trail, vec![root.join("sub")]);

        // Esc in normal browser acts like Left/h -> goes up to parent
        st.handle_key(key(KeyCode::Esc), &guard);
        assert!(st.fs_tree.as_ref().is_some() && st.fs_trail.is_empty());
    }

    #[test]
    fn confirm_purge_app_defaults_to_files_only_and_toggles_native_and_stop_running() {
        use crate::pkgmanager::InstalledPackage;
        use crate::ui::tui::scanner_bg::AppFootprint;

        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let guard = SafetyGuard::new(&paths, &Config::default());
        std::fs::create_dir_all(&paths.config_dir).unwrap();
        std::fs::write(paths.home.join(".bashrc"), "alias dc='discord'\n").unwrap();

        let mut st = TuiState::new(paths.home.clone(), ViewTab::Apps, true, paths.clone());
        st.apps_scanning = false;
        st.apps = vec![AppFootprint {
            name: "discord".into(),
            manager: "pacman".into(),
            is_orphan: false,
            packages: vec![InstalledPackage {
                manager: "pacman",
                canonical_id: "discord".into(),
                display_name: "discord".into(),
                extra_identifiers: vec![],
                uninstall_cmd: vec![
                    "sudo".into(),
                    "pacman".into(),
                    "-Rns".into(),
                    "discord".into(),
                ],
                standalone_paths: vec![],
            }],
            artifacts: vec![],
            total_bytes: 0,
        }];

        // Pressing 'p' emits PreparePurgeApp so caller can query live processes cleanly
        let eff = st.handle_key(key(KeyCode::Char('p')), &guard);
        assert!(
            matches!(eff, TuiEffect::PreparePurgeApp { ref app_name } if app_name == "discord")
        );

        st.open_confirm_purge_app(
            "discord",
            vec![RunningProcess {
                pid: 4242,
                comm: "Discord".into(),
                cmdline: "/opt/discord/Discord".into(),
            }],
        );
        match st.popup {
            Popup::ConfirmPurgeApp {
                purge_native,
                stop_running,
                ref references,
                ..
            } => {
                assert!(!purge_native);
                assert!(!stop_running);
                assert_eq!(references.len(), 1);
            }
            ref other => panic!("expected ConfirmPurgeApp, got {other:?}"),
        }

        // Toggle 'm' (native package removal) and 'k' (enable stop running before purge)
        st.handle_key(key(KeyCode::Char('m')), &guard);
        st.handle_key(key(KeyCode::Char('k')), &guard);
        let eff = st.handle_key(key(KeyCode::Char('y')), &guard);
        match eff {
            TuiEffect::ExecutePurgeApp {
                purge_native,
                stop_procs,
                ..
            } => {
                assert!(purge_native);
                assert_eq!(stop_procs.len(), 1);
                assert_eq!(stop_procs[0].pid, 4242);
            }
            other => panic!("expected ExecutePurgeApp, got {other:?}"),
        }
    }

    #[test]
    fn tui_trim_cache_never_targets_retro_uninstaller_backups() {
        use crate::ui::tui::scanner_bg::scan_fs_sync;
        use std::sync::atomic::AtomicBool;

        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let guard = SafetyGuard::new(&paths, &Config::default());
        std::fs::create_dir_all(paths.cache_dir.join("mesa")).unwrap();
        std::fs::write(paths.cache_dir.join("mesa/shader.bin"), vec![1u8; 512]).unwrap();
        std::fs::create_dir_all(paths.backup_dir()).unwrap();
        std::fs::write(paths.backup_dir().join("keep.tar.gz"), vec![2u8; 2048]).unwrap();

        let cancel = AtomicBool::new(false);
        let tree = scan_fs_sync(&paths.cache_dir, &paths, &cancel, &mut |_| {}).unwrap();
        let mut st = TuiState::new(paths.cache_dir.clone(), ViewTab::Files, true, paths.clone());
        st.fs_scanning = false;
        st.fs_tree = Some(tree);

        st.handle_key(key(KeyCode::Char('T')), &guard);
        match st.popup {
            Popup::ConfirmDelete { ref targets, .. } => {
                assert_eq!(targets, &vec![paths.cache_dir.join("mesa")]);
            }
            ref other => panic!("expected ConfirmDelete for mesa cache only, got {other:?}"),
        }
    }

    #[test]
    fn settings_menu_opens_on_z_toggles_persisted_and_view_options_and_emits_save() {
        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let cfg = Config::default();
        let guard = SafetyGuard::new(&paths, &cfg);
        let mut st = TuiState::new(paths.home.clone(), ViewTab::Files, true, paths);
        st.fs_scanning = false;

        // 'z' opens Settings modal at item 0 (AutoBackup)
        let eff = st.handle_key(key(KeyCode::Char('z')), &guard);
        assert!(matches!(eff, TuiEffect::None));
        assert!(matches!(st.popup, Popup::Settings { cursor: 0 }));

        // Toggle AutoBackup (item 0) -> emits SaveConfigSettings
        let eff = st.handle_key(key(KeyCode::Enter), &guard);
        assert!(!st.auto_backup);
        assert!(matches!(
            eff,
            TuiEffect::SaveConfigSettings {
                auto_backup: false,
                ..
            }
        ));

        // Move down to Theme (item 1) and cycle theme -> Cyber/Amber
        st.handle_key(key(KeyCode::Down), &guard);
        assert!(matches!(st.popup, Popup::Settings { cursor: 1 }));
        let eff = st.handle_key(key(KeyCode::Right), &guard);
        assert_eq!(st.theme, ThemeName::Amber);
        assert!(matches!(
            eff,
            TuiEffect::SaveConfigSettings {
                theme: ThemeName::Amber,
                ..
            }
        ));

        // Move down to SizeMode (item 3, non-persisted view option) -> no disk write
        st.handle_key(key(KeyCode::Char('j')), &guard);
        st.handle_key(key(KeyCode::Char('j')), &guard);
        assert!(matches!(st.popup, Popup::Settings { cursor: 3 }));
        let eff = st.handle_key(key(KeyCode::Char(' ')), &guard);
        assert_eq!(st.size_mode, SizeMode::Apparent);
        assert!(matches!(eff, TuiEffect::None));

        // Explicit 'w' triggers SaveConfigSettings even while on a view item
        let eff = st.handle_key(key(KeyCode::Char('w')), &guard);
        assert!(matches!(eff, TuiEffect::SaveConfigSettings { .. }));

        // Esc closes Settings modal without changing fs_trail
        st.handle_key(key(KeyCode::Esc), &guard);
        assert!(matches!(st.popup, Popup::None));
    }

    #[test]
    fn esc_and_h_from_apps_and_inspected_artifact_stay_or_return_to_apps() {
        use crate::scanner::Artifact;
        use crate::ui::tui::scanner_bg::AppFootprint;

        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let guard = SafetyGuard::new(&paths, &Config::default());
        let art_dir = paths.config_dir.join("discord");
        let sub_cache = art_dir.join("Cache");
        std::fs::create_dir_all(&sub_cache).unwrap();

        let mut st = TuiState::new(paths.home.clone(), ViewTab::Apps, true, paths);
        st.apps_scanning = false;
        st.apps_loaded = true;
        st.apps = vec![AppFootprint {
            name: "discord".into(),
            manager: "orphan".into(),
            is_orphan: true,
            packages: vec![],
            artifacts: vec![Artifact {
                category: ArtifactCategory::Config,
                path: art_dir.clone(),
                size_bytes: 2048,
                reason: "XDG config".into(),
            }],
            total_bytes: 2048,
        }];

        // Open app -> inside Apps / discord
        st.handle_key(key(KeyCode::Enter), &guard);
        assert_eq!(st.active_tab, ViewTab::Apps);
        assert_eq!(st.selected_app_name.as_deref(), Some("discord"));

        // Press Left at Apps / discord -> returns to Apps list
        st.handle_key(key(KeyCode::Left), &guard);
        assert_eq!(st.active_tab, ViewTab::Apps);
        assert!(st.selected_app_name.is_none());

        // Enter app -> move to artifact dir -> press Enter to inspect in DiskTree
        st.handle_key(key(KeyCode::Enter), &guard);
        st.handle_key(key(KeyCode::Down), &guard);
        let eff = st.handle_key(key(KeyCode::Enter), &guard);
        assert_eq!(st.active_tab, ViewTab::Files);
        assert_eq!(st.scan_root, art_dir);
        assert!(matches!(eff, TuiEffect::StartFsScan(p) if p == art_dir));

        // Simulate scan finished with subdir 'Cache' and enter it
        st.fs_scanning = false;
        st.fs_tree = Some(FsNode {
            name: "discord".into(),
            path: art_dir.clone(),
            apparent_size: 2048,
            disk_usage: 4096,
            item_count: 2,
            mtime_secs: 0,
            is_dir: true,
            is_symlink: false,
            is_hidden: false,
            is_cache: false,
            read_error: false,
            children: vec![FsNode {
                name: "Cache".into(),
                path: sub_cache.clone(),
                apparent_size: 2048,
                disk_usage: 4096,
                item_count: 1,
                mtime_secs: 0,
                is_dir: true,
                is_symlink: false,
                is_hidden: false,
                is_cache: true,
                read_error: false,
                children: vec![],
            }],
        });
        st.handle_key(key(KeyCode::Enter), &guard);
        assert_eq!(st.fs_trail, vec![sub_cache]);

        // Press Backspace inside Cache subdir -> returns to art_dir inside Files
        st.handle_key(key(KeyCode::Backspace), &guard);
        assert_eq!(st.active_tab, ViewTab::Files);
        assert!(st.fs_trail.is_empty());

        // Press Esc at art_dir root -> returns back to Apps / discord (NOT ~/.config in Files!)
        let eff = st.handle_key(key(KeyCode::Esc), &guard);
        assert!(matches!(eff, TuiEffect::None));
        assert_eq!(st.active_tab, ViewTab::Apps);
        assert_eq!(st.selected_app_name.as_deref(), Some("discord"));

        // Press Esc again -> returns to Apps list and never walks Files scan_root
        st.handle_key(key(KeyCode::Esc), &guard);
        assert_eq!(st.active_tab, ViewTab::Apps);
        assert!(st.selected_app_name.is_none());
    }

    #[test]
    fn visible_row_count_matches_visible_rows_across_views_and_filters() {
        use crate::scanner::{Artifact, ArtifactCategory};
        use crate::ui::tui::scanner_bg::AppFootprint;

        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let root = paths.home.join("work");
        let mut st = TuiState::new(root.clone(), ViewTab::Files, true, paths.clone());
        st.fs_scanning = false;
        assert_eq!(st.visible_row_count(), st.visible_rows().len());

        st.fs_tree = Some(sample_tree(&root));
        for show_hidden in [false, true] {
            st.show_hidden = show_hidden;
            for filter in ["", "small", "nonexistent"] {
                st.filter_query = filter.into();
                assert_eq!(st.visible_row_count(), st.visible_rows().len());
            }
        }
        st.filter_query.clear();
        st.fs_trail.push(root.join("sub"));
        assert_eq!(st.visible_row_count(), st.visible_rows().len());

        st.active_tab = ViewTab::Apps;
        st.apps_scanning = false;
        st.apps = vec![
            AppFootprint {
                name: "discord".into(),
                manager: "pacman".into(),
                is_orphan: false,
                packages: vec![],
                artifacts: vec![
                    Artifact {
                        category: ArtifactCategory::Config,
                        path: paths.config_dir.join("discord"),
                        size_bytes: 100,
                        reason: "cfg".into(),
                    },
                    Artifact {
                        category: ArtifactCategory::Cache,
                        path: paths.cache_dir.join("discord"),
                        size_bytes: 200,
                        reason: "cache".into(),
                    },
                ],
                total_bytes: 300,
            },
            AppFootprint {
                name: "steam".into(),
                manager: "native".into(),
                is_orphan: false,
                packages: vec![],
                artifacts: vec![],
                total_bytes: 0,
            },
        ];
        assert_eq!(st.visible_row_count(), st.visible_rows().len());
        st.filter_query = "disc".into();
        assert_eq!(st.visible_row_count(), st.visible_rows().len());

        st.selected_app_name = Some("discord".into());
        assert_eq!(st.visible_row_count(), st.visible_rows().len());
        st.filter_query = "cache".into();
        assert_eq!(st.visible_row_count(), st.visible_rows().len());
    }

    #[test]
    fn info_popup_collects_reverse_references_and_requests_owner_for_symlinks() {
        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let guard = SafetyGuard::new(&paths, &Config::default());

        let demo_dir = paths.data_dir.join("demo");
        let apps_dir = paths.data_dir.join("applications");
        std::fs::create_dir_all(&demo_dir).unwrap();
        std::fs::create_dir_all(&apps_dir).unwrap();
        std::fs::create_dir_all(&paths.config_dir).unwrap();
        std::fs::write(
            apps_dir.join("demo.desktop"),
            format!(
                "[Desktop Entry]\nName=Demo\nExec={}/run.sh\n",
                demo_dir.display()
            ),
        )
        .unwrap();

        let sys_bin = dir.path().join("usr/bin/demo");
        std::fs::create_dir_all(sys_bin.parent().unwrap()).unwrap();
        std::fs::write(&sys_bin, b"bin").unwrap();
        let link_bin = paths.data_dir.join("demo-link");
        std::os::unix::fs::symlink(&sys_bin, &link_bin).unwrap();

        let mut st = TuiState::new(paths.data_dir.clone(), ViewTab::Files, true, paths.clone());
        st.fs_scanning = false;
        st.fs_tree = Some(FsNode {
            name: "share".into(),
            path: paths.data_dir.clone(),
            apparent_size: 20,
            disk_usage: 20,
            item_count: 2,
            mtime_secs: 0,
            is_dir: true,
            is_symlink: false,
            is_hidden: false,
            is_cache: false,
            read_error: false,
            children: vec![
                FsNode {
                    name: "demo".into(),
                    path: demo_dir.clone(),
                    apparent_size: 10,
                    disk_usage: 10,
                    item_count: 1,
                    mtime_secs: 0,
                    is_dir: true,
                    is_symlink: false,
                    is_hidden: false,
                    is_cache: false,
                    read_error: false,
                    children: vec![],
                },
                FsNode {
                    name: "demo-link".into(),
                    path: link_bin.clone(),
                    apparent_size: 10,
                    disk_usage: 10,
                    item_count: 1,
                    mtime_secs: 0,
                    is_dir: false,
                    is_symlink: true,
                    is_hidden: false,
                    is_cache: false,
                    read_error: false,
                    children: vec![],
                },
            ],
        });

        // Row 0 is demo (sorted by size tie -> name asc 'demo' before 'demo-link'? Let's find exact row!)
        let rows = st.visible_rows();
        st.cursor = rows
            .iter()
            .position(|r| matches!(r, DisplayRow::FsChild { path, .. } if path == &demo_dir))
            .unwrap();
        let eff = st.handle_key(key(KeyCode::Char('i')), &guard);
        assert!(matches!(eff, TuiEffect::None));
        match &st.popup {
            Popup::Info(info) => {
                let relations = info.relations.as_ref().expect("path relations");
                assert_eq!(relations.references.len(), 1);
                assert!(relations.references[0].origin.ends_with("demo.desktop"));
            }
            other => panic!("expected Popup::Info, got {other:?}"),
        }

        st.handle_key(key(KeyCode::Esc), &guard);
        st.cursor = rows
            .iter()
            .position(|r| matches!(r, DisplayRow::FsChild { path, .. } if path == &link_bin))
            .unwrap();
        let link_eff = st.handle_key(key(KeyCode::Char('i')), &guard);
        assert!(matches!(link_eff, TuiEffect::InspectPathOwner(p) if p == link_bin));
    }

    #[test]
    fn health_tab_supports_checkboxes_safe_toggle_all_toggle_and_sweep_confirmation() {
        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let guard = SafetyGuard::new(&paths, &Config::default());
        let cache_dir = paths.cache_dir.join("stale-cache");
        let desktop_file = paths.data_dir.join("applications/broken.desktop");
        std::fs::create_dir_all(&cache_dir).unwrap();
        std::fs::create_dir_all(desktop_file.parent().unwrap()).unwrap();
        std::fs::write(&desktop_file, "[Desktop Entry]\nExec=/missing\n").unwrap();

        let mut st = TuiState::new(paths.home.clone(), ViewTab::Health, true, paths.clone());
        st.apply_health_scan(vec![
            HealthItem {
                id: "cache:stale-cache".into(),
                kind: HealthKind::JunkCache,
                target: HealthTarget::Path(cache_dir.clone()),
                display_name: "stale-cache".into(),
                reason: "Cleanable user cache".into(),
                size_bytes: 4096,
            },
            HealthItem {
                id: format!("desktop:{}", desktop_file.display()),
                kind: HealthKind::BrokenDesktop,
                target: HealthTarget::Path(desktop_file.clone()),
                display_name: "broken.desktop".into(),
                reason: "Exec target '/missing' not found".into(),
                size_bytes: 64,
            },
            HealthItem {
                id: "pkg:pacman:unused-lib".into(),
                kind: HealthKind::PackageOrphan,
                target: HealthTarget::Package {
                    manager: "pacman".into(),
                    name: "unused-lib".into(),
                },
                display_name: "unused-lib".into(),
                reason: "Orphaned dependency package (pacman)".into(),
                size_bytes: 0,
            },
        ]);
        assert!(!st.health_scanning);
        assert_eq!(st.visible_row_count(), 3);

        // Space toggles single item and moves cursor down
        st.handle_key(key(KeyCode::Char(' ')), &guard);
        assert_eq!(st.marked_health.len(), 1);
        assert_eq!(st.cursor, 1);

        // 'S' marks safe junk defaults (JunkCache + BrokenDesktop) and excludes PackageOrphan
        st.handle_key(key(KeyCode::Char('S')), &guard);
        assert_eq!(st.marked_health.len(), 2);
        assert!(!st.marked_health.contains("pkg:pacman:unused-lib"));

        // Pressing 'S' again unmarks all safe junk defaults
        st.handle_key(key(KeyCode::Char('S')), &guard);
        assert!(st.marked_health.is_empty());

        // 'A' toggles all 3 items (including PackageOrphan)
        st.handle_key(key(KeyCode::Char('A')), &guard);
        assert_eq!(st.marked_health.len(), 3);

        // 'd' opens ConfirmHealthSweep and 'b'/'y' confirms ExecuteHealthSweep
        st.handle_key(key(KeyCode::Char('d')), &guard);
        assert!(matches!(
            st.popup,
            Popup::ConfirmHealthSweep {
                fs_total_bytes: 4160,
                pkg_count: 1,
                ..
            }
        ));
        st.handle_key(key(KeyCode::Char('b')), &guard);
        assert!(!st.auto_backup);
        let eff = st.handle_key(key(KeyCode::Char('y')), &guard);
        match eff {
            TuiEffect::ExecuteHealthSweep { items, backup } => {
                assert_eq!(items.len(), 3);
                assert!(!backup);
                st.remove_swept_health_items(&items);
            }
            other => panic!("expected ExecuteHealthSweep, got {other:?}"),
        }
        assert!(st.health_items.is_empty());
        assert!(st.marked_health.is_empty());
    }

    #[test]
    fn health_tab_enter_opens_dir_in_files_and_esc_returns_to_health() {
        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let guard = SafetyGuard::new(&paths, &Config::default());
        let first_dir = paths.cache_dir.join("aaa-cache");
        let orphan_dir = paths.data_dir.join("orphan-app");
        std::fs::create_dir_all(&first_dir).unwrap();
        std::fs::create_dir_all(&orphan_dir).unwrap();

        let mut st = TuiState::new(paths.home.clone(), ViewTab::Health, true, paths.clone());
        st.apply_health_scan(vec![
            HealthItem {
                id: format!("cache:{}", first_dir.display()),
                kind: HealthKind::JunkCache,
                target: HealthTarget::Path(first_dir),
                display_name: "aaa-cache".into(),
                reason: "Cleanable user cache".into(),
                size_bytes: 512,
            },
            HealthItem {
                id: format!("orphan:{}", orphan_dir.display()),
                kind: HealthKind::OrphanResidual,
                target: HealthTarget::Path(orphan_dir.clone()),
                display_name: "orphan-app".into(),
                reason: "No matching installed package".into(),
                size_bytes: 128,
            },
        ]);
        st.cursor = 1;

        let eff = st.handle_key(key(KeyCode::Enter), &guard);
        assert_eq!(st.active_tab, ViewTab::Files);
        assert_eq!(st.cursor, 0);
        assert!(matches!(eff, TuiEffect::StartFsScan(p) if p == orphan_dir));

        st.fs_scanning = false;
        st.handle_key(key(KeyCode::Esc), &guard);
        assert_eq!(st.active_tab, ViewTab::Health);
        assert_eq!(st.cursor, 1);

        // Esc in Health returns to prior tab and cursor; 'h' in Files restores Files + cursor
        st.health_prev_tab = ViewTab::Files;
        st.health_prev_cursor = 2;
        st.fs_tree = Some(sample_tree(&paths.home));
        st.handle_key(key(KeyCode::Esc), &guard);
        assert_eq!(st.active_tab, ViewTab::Files);
        assert_eq!(st.cursor, 2); // sample_tree has 3 children including .cache

        st.cursor = 1;
        st.handle_key(key(KeyCode::Char('h')), &guard);
        assert_eq!(st.active_tab, ViewTab::Health);
        st.handle_key(key(KeyCode::Char('h')), &guard);
        assert_eq!(st.active_tab, ViewTab::Files);
        assert_eq!(st.cursor, 1);
    }

    #[test]
    fn remove_swept_health_items_updates_apps_and_trim_cache_includes_orphan_cache_with_filter() {
        use crate::pkgmanager::InstalledPackage;
        use crate::scanner::{Artifact, ArtifactCategory};
        use crate::ui::tui::scanner_bg::AppFootprint;

        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let guard = SafetyGuard::new(&paths, &Config::default());
        let keep_data = paths.data_dir.join("unused-dep");
        let orphan_cache = paths.cache_dir.join("ghost-cache");
        let other_cache = paths.cache_dir.join("other-cache");
        std::fs::create_dir_all(&keep_data).unwrap();
        std::fs::create_dir_all(&orphan_cache).unwrap();
        std::fs::create_dir_all(&other_cache).unwrap();

        let mut st = TuiState::new(paths.home.clone(), ViewTab::Health, true, paths);
        st.apps = vec![AppFootprint {
            name: "unused-dep".into(),
            manager: "pacman".into(),
            is_orphan: false,
            packages: vec![InstalledPackage {
                manager: "pacman",
                canonical_id: "unused-dep".into(),
                display_name: "unused-dep".into(),
                extra_identifiers: vec![],
                uninstall_cmd: vec![],
                standalone_paths: vec![],
            }],
            artifacts: vec![Artifact {
                path: keep_data,
                category: ArtifactCategory::Data,
                size_bytes: 256,
                reason: "leftover".into(),
            }],
            total_bytes: 256,
        }];
        let pkg_item = HealthItem {
            id: "pkg:pacman:unused-dep".into(),
            kind: HealthKind::PackageOrphan,
            target: HealthTarget::Package {
                manager: "pacman".into(),
                name: "unused-dep".into(),
            },
            display_name: "unused-dep".into(),
            reason: "orphan".into(),
            size_bytes: 0,
        };
        st.apply_health_scan(vec![
            pkg_item.clone(),
            HealthItem {
                id: format!("orphan:{}", orphan_cache.display()),
                kind: HealthKind::OrphanResidual,
                target: HealthTarget::Path(orphan_cache.clone()),
                display_name: "ghost-cache".into(),
                reason: "orphan cache".into(),
                size_bytes: 128,
            },
            HealthItem {
                id: format!("cache:{}", other_cache.display()),
                kind: HealthKind::JunkCache,
                target: HealthTarget::Path(other_cache),
                display_name: "other-cache".into(),
                reason: "cache".into(),
                size_bytes: 64,
            },
        ]);

        // Uninstalling PackageOrphan must mark existing AppFootprint as orphan when artifacts remain
        st.remove_swept_health_items(std::slice::from_ref(&pkg_item));
        assert_eq!(st.apps.len(), 1);
        assert!(st.apps[0].packages.is_empty());
        assert!(st.apps[0].is_orphan);

        // Trim Cache in Health respects filter and includes OrphanResidual inside cache_dir
        st.filter_query = "ghost".into();
        st.handle_key(key(KeyCode::Char('T')), &guard);
        match &st.popup {
            Popup::ConfirmHealthSweep { items, .. } => {
                assert_eq!(items.len(), 1);
                assert_eq!(items[0].target, HealthTarget::Path(orphan_cache));
            }
            other => panic!("expected ConfirmHealthSweep, got {other:?}"),
        }
    }
}
