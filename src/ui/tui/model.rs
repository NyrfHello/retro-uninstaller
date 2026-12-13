use crossterm::event::KeyCode;
use std::cell::RefCell;
use std::cmp::Ordering;
use std::collections::{BTreeSet, BinaryHeap, HashMap};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use crate::backup::BackupSummary;
use crate::config::{Config, ThemeName};
use crate::disktree::size::path_size;
use crate::paths::SystemPaths;
use crate::process::RunningProcess;
use crate::scanner::references::ConfigReference;
use crate::scanner::reverse::PathRelations;
use crate::scanner::{Artifact, ArtifactCategory};
use crate::trash::TrashItem;
use crate::ui::theme::Palette;
use crate::ui::tui::scanner_bg::{AppFootprint, AppsScanProgress, FsNode, ScanProgress};

const MAX_DEEP_FIND_MATCHES: usize = 500;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeepFindStatus {
    Threshold,
    Hits { shown: usize, total: usize },
}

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
    DeepScan,
}

pub const SETTING_ITEMS: [SettingItem; 10] = [
    SettingItem::AutoBackup,
    SettingItem::Theme,
    SettingItem::ConfirmPrompt,
    SettingItem::SizeMode,
    SettingItem::ShowHidden,
    SettingItem::DirsFirst,
    SettingItem::ShowCounts,
    SettingItem::ShowMtime,
    SettingItem::GraphMode,
    SettingItem::DeepScan,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewTab {
    Files,
    Apps,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolScreen {
    Health,
    Restore,
    Trash,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HealthKind {
    BrokenDesktop,
    BrokenSystemd,
    DeadSymlink,
    BrokenMimeapp { line_number: usize },
    ManagerOrphan { manager: String, package: String },
    OrphanResidual,
}

impl HealthKind {
    pub fn badge(&self) -> &'static str {
        match self {
            Self::BrokenDesktop => "DESKTOP",
            Self::BrokenSystemd => "SYSTEMD",
            Self::DeadSymlink => "SYMLINK",
            Self::BrokenMimeapp { .. } => "MIMEAPP",
            Self::ManagerOrphan { .. } => "PKG ORPH",
            Self::OrphanResidual => "ORPHAN",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HealthEntry {
    pub id: String,
    pub kind: HealthKind,
    pub label: String,
    pub path: Option<PathBuf>,
    pub size_bytes: u64,
    pub reason: String,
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
        pkg_bytes: u64,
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
    TrashEntry {
        id: String,
        original_path: PathBuf,
        deletion_date: String,
        size_bytes: u64,
        is_dir: bool,
        is_symlink: bool,
        marked: bool,
    },
    BackupEntry {
        summary: BackupSummary,
        marked: bool,
    },
    HealthItem {
        entry: HealthEntry,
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
        scroll: usize,
    },
    ConfirmTrash {
        title: String,
        targets: Vec<PathBuf>,
        total_bytes: u64,
        confirm_yes: bool,
        scroll: usize,
    },
    ConfirmRestoreTrash {
        items: Vec<TrashItem>,
        confirm_yes: bool,
        scroll: usize,
    },
    ConfirmDeleteTrash {
        items: Vec<TrashItem>,
        total_bytes: u64,
        confirm_yes: bool,
        scroll: usize,
    },
    ConfirmEmptyTrash {
        count: usize,
        total_bytes: u64,
        confirm_yes: bool,
    },
    ConfirmRestore {
        summary: BackupSummary,
        collisions: Vec<PathBuf>,
        confirm_yes: bool,
    },
    ConfirmDeleteBackups {
        targets: Vec<BackupSummary>,
        total_bytes: u64,
        confirm_yes: bool,
        scroll: usize,
    },
    ConfirmPruneBackups {
        doomed: Vec<BackupSummary>,
        keep_count: usize,
        confirm_yes: bool,
        scroll: usize,
    },
    BackupManifest {
        summary: BackupSummary,
        entries: Vec<PathBuf>,
        scroll: usize,
    },
    ConfirmHealthClean {
        entries: Vec<HealthEntry>,
        total_bytes: u64,
        confirm_yes: bool,
        scroll: usize,
    },
    ConfirmPurgeApp {
        app: AppFootprint,
        confirm_yes: bool,
        purge_native: bool,
        running_procs: Vec<RunningProcess>,
        stop_running: bool,
        references: Vec<ConfigReference>,
        required_by: Vec<String>,
        removal_preview: Vec<String>,
        clean_mimeapps: bool,
        scroll: usize,
    },
    ConfirmPurgeBatch {
        apps: Vec<AppFootprint>,
        confirm_yes: bool,
        purge_native: bool,
        running_procs: Vec<RunningProcess>,
        stop_running: bool,
        references: Vec<ConfigReference>,
        required_by: Vec<String>,
        removal_preview: Vec<String>,
        clean_mimeapps: bool,
        scroll: usize,
    },
    ConfirmSudoRemove {
        targets: Vec<PathBuf>,
        confirm_yes: bool,
        scroll: usize,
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
    ExecuteHealthClean {
        entries: Vec<HealthEntry>,
        backup: bool,
    },
    LoadBackups,
    InspectBackupArchive(BackupSummary),
    ExecuteRestoreBackup(BackupSummary),
    ExecuteDeleteBackups(Vec<PathBuf>),
    LoadTrash,
    InspectPathOwner(PathBuf),
    PreparePurgeApp {
        app_name: String,
    },
    PrepareBatchPurge {
        app_names: Vec<String>,
    },
    ExecuteDelete {
        targets: Vec<PathBuf>,
        label: String,
        backup: bool,
    },
    ExecuteTrash {
        targets: Vec<PathBuf>,
        label: String,
    },
    ExecuteTrashRestore {
        items: Vec<TrashItem>,
    },
    ExecuteTrashDelete {
        items: Vec<TrashItem>,
    },
    ExecuteEmptyTrash,
    ExecutePurgeApp {
        app: AppFootprint,
        backup: bool,
        purge_native: bool,
        stop_procs: Vec<RunningProcess>,
        references: Vec<ConfigReference>,
        clean_mimeapps: bool,
    },
    ExecutePurgeBatch {
        apps: Vec<AppFootprint>,
        backup: bool,
        purge_native: bool,
        stop_procs: Vec<RunningProcess>,
        references: Vec<ConfigReference>,
        clean_mimeapps: bool,
    },
    ExecuteSudoRemove {
        targets: Vec<PathBuf>,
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
    pub active_screen: Option<ToolScreen>,
    pub browser_cursor_saved: usize,
    pub scan_root: PathBuf,
    pub pending_fs_target: Option<PathBuf>,
    pub fs_tree: Option<FsNode>,
    pub fs_trail: Vec<PathBuf>,
    pub fs_cursor_history: Vec<usize>,
    pub fs_scanning: bool,
    pub fs_progress: ScanProgress,
    pub apps: Vec<AppFootprint>,
    pub selected_app_name: Option<String>,
    pub apps_cursor_saved: usize,
    pub apps_artifact_cursor_saved: usize,
    pub files_cursor_saved: usize,
    pub apps_return_root: Option<PathBuf>,
    pub apps_scanning: bool,
    pub apps_loaded: bool,
    pub apps_progress: AppsScanProgress,
    pub health_scanning: bool,
    pub health_loaded: bool,
    pub trash_items: Vec<TrashItem>,
    pub marked_trash: BTreeSet<String>,
    pub trash_loaded: bool,
    pub backups: Vec<BackupSummary>,
    pub marked_backups: BTreeSet<PathBuf>,
    pub backups_loaded: bool,
    pub health_items: Vec<HealthEntry>,
    pub marked_health: BTreeSet<String>,
    pub action_running: bool,
    pub action_title: String,
    pub action_detail: String,
    pub action_progress: (usize, usize),
    pub cursor: usize,
    pub page_size: usize,
    pub sort_field: SortField,
    pub sort_order: SortOrder,
    pub size_mode: SizeMode,
    pub graph_mode: GraphMode,
    pub dirs_first: bool,
    pub show_counts: bool,
    pub show_mtime: bool,
    pub show_hidden: bool,
    pub deep_scan: bool,
    pub auto_backup: bool,
    pub theme: ThemeName,
    pub confirm_prompt: bool,
    pub marked: BTreeSet<PathBuf>,
    pub marked_apps: BTreeSet<String>,
    pub path_mtimes: HashMap<PathBuf, u64>,
    pub filter_active: bool,
    pub filter_deep: bool,
    pub filter_query: String,
    pub search_cursor_on: bool,
    pub popup: Popup,
    pub status_msg: String,
    pub paths: SystemPaths,
    pub spinner_tick: usize,
    fs_tree_rev: u64,
    fs_search_cache: RefCell<Option<FsSearchSnapshot>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FsSearchKey {
    fs_tree_rev: u64,
    node_ptr: usize,
    node_children_ptr: usize,
    node_items: u64,
    node_disk: u64,
    node_apparent: u64,
    node_children_len: usize,
    filter_query: String,
    filter_deep: bool,
    show_hidden: bool,
    sort_field: SortField,
    sort_order: SortOrder,
    dirs_first: bool,
    size_mode: SizeMode,
}

#[derive(Debug, Clone)]
struct CachedFsItem {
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
}

#[derive(Debug, Clone)]
struct FsSearchSnapshot {
    key: FsSearchKey,
    items: Vec<CachedFsItem>,
    deep_status: Option<DeepFindStatus>,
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
            active_screen: None,
            browser_cursor_saved: 0,
            scan_root,
            pending_fs_target: None,
            fs_tree: None,
            fs_trail: Vec::new(),
            fs_cursor_history: Vec::new(),
            fs_scanning: initial_tab == ViewTab::Files,
            fs_progress: ScanProgress::default(),
            apps: Vec::new(),
            selected_app_name: None,
            apps_cursor_saved: 0,
            apps_artifact_cursor_saved: 0,
            files_cursor_saved: 0,
            apps_return_root: None,
            apps_scanning: initial_tab == ViewTab::Apps,
            apps_loaded: false,
            apps_progress: AppsScanProgress::default(),
            health_scanning: false,
            health_loaded: false,
            trash_items: Vec::new(),
            marked_trash: BTreeSet::new(),
            trash_loaded: false,
            backups: Vec::new(),
            marked_backups: BTreeSet::new(),
            backups_loaded: false,
            health_items: Vec::new(),
            marked_health: BTreeSet::new(),
            action_running: false,
            action_title: String::new(),
            action_detail: String::new(),
            action_progress: (0, 0),
            cursor: 0,
            page_size: 10,
            sort_field: SortField::Size,
            sort_order: SortOrder::Desc,
            size_mode: SizeMode::DiskUsage,
            graph_mode: GraphMode::Both,
            dirs_first: false,
            show_counts: true,
            show_mtime: false,
            show_hidden: true,
            deep_scan: true,
            auto_backup,
            theme: ThemeName::Plain,
            confirm_prompt: true,
            marked: BTreeSet::new(),
            marked_apps: BTreeSet::new(),
            path_mtimes: HashMap::new(),
            filter_active: false,
            filter_deep: false,
            filter_query: String::new(),
            search_cursor_on: true,
            popup: Popup::None,
            status_msg: String::new(),
            paths,
            spinner_tick: 0,
            fs_tree_rev: 0,
            fs_search_cache: RefCell::new(None),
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
            SettingItem::DeepScan => ("Deep home dotfile scan", bool_label(self.deep_scan), false),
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
            SettingItem::DeepScan => {
                self.deep_scan = !self.deep_scan;
                self.apps_loaded = false;
                if self.active_tab == ViewTab::Apps && !self.apps_scanning {
                    self.apps_scanning = true;
                    TuiEffect::StartAppsScan
                } else {
                    TuiEffect::None
                }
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

    fn lookup_fs_node<'a>(node: &'a FsNode, target: &Path) -> Option<&'a FsNode> {
        if node.path == target {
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

    fn lookup_fs_chain<'a>(node: &'a FsNode, target: &Path, chain: &mut Vec<&'a FsNode>) -> bool {
        if node.path == target {
            return true;
        }
        if target.starts_with(&node.path) {
            for child in &node.children {
                if target == child.path || target.starts_with(&child.path) {
                    chain.push(child);
                    if Self::lookup_fs_chain(child, target, chain) {
                        return true;
                    }
                    chain.pop();
                }
            }
        }
        false
    }

    fn resolve_target_in_tree(&self, target: &Path) -> Option<PathBuf> {
        let tree = self.fs_tree.as_ref()?;
        if Self::lookup_fs_node(tree, target).is_some() {
            return Some(target.to_path_buf());
        }
        if let Ok(canon) = std::fs::canonicalize(target)
            && Self::lookup_fs_node(tree, &canon).is_some()
        {
            return Some(canon);
        }
        None
    }

    /// Navigates `fs_trail` and `fs_cursor_history` to `target` inside the already-loaded `fs_tree`.
    pub fn navigate_to_fs_path(&mut self, target: &Path) -> bool {
        let Some(resolved) = self.resolve_target_in_tree(target) else {
            return false;
        };
        let Some(tree) = self.fs_tree.as_ref() else {
            return false;
        };
        if tree.path == resolved {
            self.fs_trail.clear();
            self.fs_cursor_history.clear();
            if self.active_tab == ViewTab::Files {
                self.cursor = 0;
            } else {
                self.files_cursor_saved = 0;
            }
            return true;
        }
        let mut chain = Vec::new();
        if !Self::lookup_fs_chain(tree, &resolved, &mut chain) {
            return false;
        }
        let mut new_trail = Vec::with_capacity(chain.len());
        let mut new_history = Vec::with_capacity(chain.len());
        let mut parent = tree;
        for (depth, node) in chain.iter().enumerate() {
            let child_idx = self
                .sorted_fs_children_for(parent)
                .iter()
                .position(|c| c.path == node.path)
                .unwrap_or(0);
            let row_offset = usize::from(depth > 0);
            new_history.push(child_idx + row_offset);
            new_trail.push(node.path.clone());
            parent = node;
        }
        self.fs_trail = new_trail;
        self.fs_cursor_history = new_history;
        if self.active_tab == ViewTab::Files {
            self.cursor = 0;
            self.clamp_cursor();
        } else {
            self.files_cursor_saved = 0;
        }
        true
    }

    /// Navigates to `target` or its nearest surviving ancestor inside `fs_tree`.
    pub fn navigate_to_closest_fs_path(&mut self, target: &Path) -> bool {
        let mut cur = Some(target);
        while let Some(p) = cur {
            if self.navigate_to_fs_path(p) {
                return true;
            }
            cur = p.parent();
        }
        false
    }

    /// Trims `fs_trail` back to the deepest surviving node in `fs_tree` (e.g. after `r` rescan).
    pub fn prune_missing_fs_trail(&mut self) {
        while !self.fs_trail.is_empty() && self.current_fs_node().is_none() {
            self.fs_trail.pop();
            self.fs_cursor_history.pop();
        }
        if self.active_tab == ViewTab::Files {
            self.clamp_cursor();
        }
    }

    fn select_fs_item(&mut self, target: &Path) {
        let rows = self.visible_rows();
        if let Some(pos) = rows
            .iter()
            .position(|r| matches!(r, DisplayRow::FsChild { path, .. } if path == target))
        {
            self.cursor = pos;
        }
    }

    pub fn refresh_path_mtimes(&mut self) {
        for app in &self.apps {
            for art in &app.artifacts {
                let mtime = if let Some(tree) = self.fs_tree.as_ref()
                    && let Some(node) = Self::lookup_fs_node(tree, &art.path)
                {
                    node.mtime_secs
                } else {
                    std::fs::symlink_metadata(&art.path)
                        .ok()
                        .and_then(|m| m.modified().ok())
                        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                        .map(|d| d.as_secs())
                        .unwrap_or(0)
                };
                self.path_mtimes.insert(art.path.clone(), mtime);
            }
        }
    }

    fn mtime_for_path(&self, path: &Path) -> u64 {
        if let Some(&m) = self.path_mtimes.get(path)
            && m > 0
        {
            return m;
        }
        if let Some(tree) = self.fs_tree.as_ref()
            && let Some(node) = Self::lookup_fs_node(tree, path)
        {
            return node.mtime_secs;
        }
        0
    }

    fn app_mtime_secs(&self, app: &AppFootprint) -> u64 {
        app.artifacts
            .iter()
            .map(|a| self.mtime_for_path(&a.path))
            .max()
            .unwrap_or(0)
    }

    fn sorted_fs_children_for<'a>(&self, node: &'a FsNode) -> Vec<&'a FsNode> {
        let mut children: Vec<&FsNode> = node
            .children
            .iter()
            .filter(|c| self.show_hidden || !c.is_hidden)
            .collect();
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
        children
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

    pub fn set_fs_tree(&mut self, tree: FsNode) {
        self.fs_tree_rev = self.fs_tree_rev.wrapping_add(1);
        *self.fs_search_cache.borrow_mut() = None;
        self.fs_tree = Some(tree);
    }

    pub fn deep_find_status(&self) -> Option<DeepFindStatus> {
        if !self.filter_deep
            || self.active_screen.is_some()
            || self.active_tab != ViewTab::Files
            || self.current_fs_node().is_none()
        {
            return None;
        }
        self.with_cached_fs_search(|snap| snap.deep_status)
    }

    fn fs_cache_key(&self, node: &FsNode) -> FsSearchKey {
        FsSearchKey {
            fs_tree_rev: self.fs_tree_rev,
            node_ptr: node as *const FsNode as usize,
            node_children_ptr: node.children.as_ptr() as usize,
            node_items: node.item_count,
            node_disk: node.disk_usage,
            node_apparent: node.apparent_size,
            node_children_len: node.children.len(),
            filter_query: self.filter_query.clone(),
            filter_deep: self.filter_deep,
            show_hidden: self.show_hidden,
            sort_field: self.sort_field,
            sort_order: self.sort_order,
            dirs_first: self.dirs_first,
            size_mode: self.size_mode,
        }
    }

    fn with_cached_fs_search<R>(&self, f: impl FnOnce(&FsSearchSnapshot) -> R) -> R {
        let Some(node) = self.current_fs_node() else {
            let empty = FsSearchSnapshot {
                key: FsSearchKey {
                    fs_tree_rev: self.fs_tree_rev,
                    node_ptr: 0,
                    node_children_ptr: 0,
                    node_items: 0,
                    node_disk: 0,
                    node_apparent: 0,
                    node_children_len: 0,
                    filter_query: self.filter_query.clone(),
                    filter_deep: self.filter_deep,
                    show_hidden: self.show_hidden,
                    sort_field: self.sort_field,
                    sort_order: self.sort_order,
                    dirs_first: self.dirs_first,
                    size_mode: self.size_mode,
                },
                items: Vec::new(),
                deep_status: None,
            };
            return f(&empty);
        };
        let key = self.fs_cache_key(node);
        {
            let borrowed = self.fs_search_cache.borrow();
            if let Some(ref snap) = *borrowed
                && snap.key == key
            {
                return f(snap);
            }
        }
        let (items, deep_status) = self.compute_fs_search(node);
        let mut cell = self.fs_search_cache.borrow_mut();
        *cell = Some(FsSearchSnapshot {
            key,
            items,
            deep_status,
        });
        f(cell.as_ref().expect("snapshot just populated"))
    }

    fn compute_fs_search(&self, node: &FsNode) -> (Vec<CachedFsItem>, Option<DeepFindStatus>) {
        let filter = ParsedFilter::parse(&self.filter_query);
        if !self.filter_deep {
            let items = self.collect_flat_fs_items(node, &filter);
            return (items, None);
        }
        if !filter.should_run_deep() {
            let items = self.collect_flat_fs_items(node, &filter);
            return (items, Some(DeepFindStatus::Threshold));
        }
        let (items, total_matches) = self.collect_deep_fs_items(node, &filter);
        let status = Some(DeepFindStatus::Hits {
            shown: items.len(),
            total: total_matches,
        });
        (items, status)
    }

    fn collect_flat_fs_items(&self, node: &FsNode, filter: &ParsedFilter) -> Vec<CachedFsItem> {
        let mut list: Vec<(&FsNode, u64)> = node
            .children
            .iter()
            .filter(|c| self.show_hidden || !c.is_hidden)
            .filter_map(|c| {
                let sz = self.node_size(c);
                filter.matches_fs_flat(c, sz).then_some((c, sz))
            })
            .collect();
        list.sort_by(|(a, a_sz), (b, b_sz)| {
            cmp_fs_user_fields(
                a,
                *a_sz,
                b,
                *b_sz,
                self.sort_field,
                self.sort_order,
                self.dirs_first,
            )
        });
        list.into_iter()
            .map(|(c, sz)| cached_item_from_node(c, sz, c.name.clone()))
            .collect()
    }

    fn collect_deep_fs_items(
        &self,
        root_node: &FsNode,
        filter: &ParsedFilter,
    ) -> (Vec<CachedFsItem>, usize) {
        struct DeepHit<'a> {
            node: &'a FsNode,
            dir_slot: Option<usize>,
            tier: u8,
            depth: usize,
            size_bytes: u64,
            use_text_rank: bool,
            sort_field: SortField,
            sort_order: SortOrder,
            dirs_first: bool,
        }

        impl<'a> DeepHit<'a> {
            fn cmp_rank(&self, other: &Self) -> Ordering {
                if self.use_text_rank {
                    let ord = self
                        .tier
                        .cmp(&other.tier)
                        .then_with(|| self.depth.cmp(&other.depth));
                    if ord != Ordering::Equal {
                        return ord;
                    }
                }
                cmp_fs_user_fields(
                    self.node,
                    self.size_bytes,
                    other.node,
                    other.size_bytes,
                    self.sort_field,
                    self.sort_order,
                    self.dirs_first,
                )
            }
        }

        impl Eq for DeepHit<'_> {}
        impl PartialEq for DeepHit<'_> {
            fn eq(&self, other: &Self) -> bool {
                self.cmp(other) == Ordering::Equal
            }
        }
        impl Ord for DeepHit<'_> {
            fn cmp(&self, other: &Self) -> Ordering {
                self.cmp_rank(other)
            }
        }
        impl PartialOrd for DeepHit<'_> {
            fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
                Some(self.cmp(other))
            }
        }

        struct WalkCtx<'a, 'b> {
            state: &'a TuiState,
            filter: &'b ParsedFilter,
            use_text_rank: bool,
            has_slash_terms: bool,
            needs_rel_scratch: bool,
            parent_arena: Vec<(&'a str, Option<usize>)>,
            scratch_chain: Vec<&'a str>,
            scratch_rel: String,
            total_matches: usize,
            heap: BinaryHeap<DeepHit<'a>>,
        }

        fn push_arena_rel<'a>(
            parent_arena: &[(&'a str, Option<usize>)],
            slot: Option<usize>,
            leaf: &str,
            chain: &mut Vec<&'a str>,
            out: &mut String,
        ) {
            out.clear();
            chain.clear();
            let mut cur = slot;
            while let Some(idx) = cur {
                let (seg, parent) = parent_arena[idx];
                chain.push(seg);
                cur = parent;
            }
            for seg in chain.iter().rev() {
                if !out.is_empty() {
                    out.push('/');
                }
                out.push_str(seg);
            }
            if !out.is_empty() {
                out.push('/');
            }
            out.push_str(leaf);
        }

        fn walk<'a>(
            ctx: &mut WalkCtx<'a, '_>,
            node: &'a FsNode,
            dir_slot: Option<usize>,
            depth: usize,
        ) {
            for child in &node.children {
                if !ctx.state.show_hidden && child.is_hidden {
                    continue;
                }
                let sz = ctx.state.node_size(child);
                if ctx.filter.matches_fs_plain(child, sz) {
                    let slash_ok = if !ctx.has_slash_terms {
                        true
                    } else if !ctx.filter.matches_fs_slash_segments(
                        &ctx.parent_arena,
                        dir_slot,
                        &child.name,
                    ) {
                        false
                    } else if ctx.needs_rel_scratch {
                        push_arena_rel(
                            &ctx.parent_arena,
                            dir_slot,
                            &child.name,
                            &mut ctx.scratch_chain,
                            &mut ctx.scratch_rel,
                        );
                        ctx.filter.matches_fs_slash_rel(&ctx.scratch_rel)
                    } else {
                        true
                    };
                    if slash_ok {
                        ctx.total_matches += 1;
                        let tier = if ctx.use_text_rank {
                            ctx.filter.deep_match_tier(&child.name)
                        } else {
                            2
                        };
                        let cand = DeepHit {
                            node: child,
                            dir_slot,
                            tier,
                            depth,
                            size_bytes: sz,
                            use_text_rank: ctx.use_text_rank,
                            sort_field: ctx.state.sort_field,
                            sort_order: ctx.state.sort_order,
                            dirs_first: ctx.state.dirs_first,
                        };
                        if ctx.heap.len() < MAX_DEEP_FIND_MATCHES {
                            ctx.heap.push(cand);
                        } else if let Some(mut worst) = ctx.heap.peek_mut()
                            && cand < *worst
                        {
                            *worst = cand;
                        }
                    }
                }
                if child.is_dir && !child.children.is_empty() {
                    let child_slot = ctx.parent_arena.len();
                    ctx.parent_arena.push((&child.name, dir_slot));
                    walk(ctx, child, Some(child_slot), depth + 1);
                }
            }
        }

        let mut ctx = WalkCtx {
            state: self,
            filter,
            use_text_rank: filter.has_text_terms(),
            has_slash_terms: filter.has_slash_terms(),
            needs_rel_scratch: filter.needs_slash_rel_scratch(),
            parent_arena: Vec::new(),
            scratch_chain: Vec::new(),
            scratch_rel: String::new(),
            total_matches: 0,
            heap: BinaryHeap::with_capacity(MAX_DEEP_FIND_MATCHES),
        };
        walk(&mut ctx, root_node, None, 1);

        let winners = ctx.heap.into_sorted_vec();
        let mut rel_buf = String::new();
        let mut chain_buf = Vec::new();
        let items = winners
            .into_iter()
            .map(|h| {
                push_arena_rel(
                    &ctx.parent_arena,
                    h.dir_slot,
                    &h.node.name,
                    &mut chain_buf,
                    &mut rel_buf,
                );
                cached_item_from_node(h.node, h.size_bytes, rel_buf.clone())
            })
            .collect();
        (items, ctx.total_matches)
    }

    fn filtered_app_artifacts<'a>(
        &'a self,
        app: &'a AppFootprint,
        filter: &'a ParsedFilter,
    ) -> impl Iterator<Item = &'a Artifact> {
        app.artifacts
            .iter()
            .filter(move |a| filter.matches_artifact(a, self.fs_tree.as_ref(), self.filter_deep))
    }

    fn filtered_apps<'a>(
        apps: &'a [AppFootprint],
        filter: &'a ParsedFilter,
    ) -> impl Iterator<Item = &'a AppFootprint> {
        apps.iter().filter(move |a| filter.matches_app(a))
    }

    fn deep_find_supported(&self) -> bool {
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

    pub fn remove_deleted_paths(&mut self, deleted: &[PathBuf]) {
        self.fs_tree_rev = self.fs_tree_rev.wrapping_add(1);
        *self.fs_search_cache.borrow_mut() = None;
        self.marked
            .retain(|m| !deleted.iter().any(|d| m.starts_with(d)));
        if let Some(ref tree) = self.fs_tree
            && deleted.iter().any(|d| tree.path.starts_with(d))
        {
            self.fs_tree = None;
            self.fs_trail.clear();
            self.fs_cursor_history.clear();
            if self.apps_return_root.take().is_some() {
                self.active_tab = ViewTab::Apps;
            }
        } else if let Some(ref mut tree) = self.fs_tree {
            prune_fs_node(tree, deleted);
        }
        self.prune_missing_fs_trail();
        for app in &mut self.apps {
            app.artifacts
                .retain(|a| !deleted.iter().any(|d| a.path.starts_with(d)));
            app.residual_bytes = app
                .artifacts
                .iter()
                .fold(0u64, |acc, a| acc.saturating_add(a.size_bytes));
            app.total_bytes = app.pkg_bytes.saturating_add(app.residual_bytes);
        }
        self.apps.retain(|a| {
            !a.artifacts.is_empty()
                || a.pkg_bytes > 0
                || a.packages
                    .iter()
                    .any(|p| p.manager == "flatpak" || p.manager == "snap")
        });
        let remaining_names: BTreeSet<&str> = self.apps.iter().map(|a| a.name.as_str()).collect();
        self.marked_apps
            .retain(|name| remaining_names.contains(name.as_str()));
        if let Some(ref sel) = self.selected_app_name
            && !self.apps.iter().any(|a| &a.name == sel)
        {
            self.selected_app_name = None;
        }
        self.clamp_cursor();
    }

    pub fn mark_app_packages_uninstalled(&mut self, app_name: &str) {
        if let Some(app) = self.apps.iter_mut().find(|a| a.name == app_name) {
            app.packages.clear();
            app.manager = "orphan".into();
            app.is_orphan = true;
            app.pkg_bytes = 0;
            app.total_bytes = app.residual_bytes;
        }
    }

    /// Removes one uninstalled package from an app entry, recalculating `manager`,
    /// `pkg_bytes`, `is_orphan`, and `total_bytes` so partial multi-manager failures stay accurate.
    pub fn mark_package_uninstalled(&mut self, app_name: &str, manager: &str, canonical_id: &str) {
        if let Some(app) = self.apps.iter_mut().find(|a| a.name == app_name) {
            let mut removed_bytes = 0u64;
            app.packages.retain(|p| {
                let matched = p.manager == manager && p.canonical_id == canonical_id;
                if matched {
                    removed_bytes = removed_bytes.saturating_add(p.installed_size_bytes);
                }
                !matched
            });
            if app.packages.is_empty() {
                app.manager = "orphan".into();
                app.is_orphan = true;
                app.pkg_bytes = 0;
            } else {
                let mut mgrs = Vec::new();
                for p in &app.packages {
                    if !mgrs.contains(&p.manager) {
                        mgrs.push(p.manager);
                    }
                }
                app.manager = mgrs.join(",");
                app.pkg_bytes = app.pkg_bytes.saturating_sub(removed_bytes);
            }
            app.total_bytes = app.pkg_bytes.saturating_add(app.residual_bytes);
        }
    }

    pub fn remove_purged_app(&mut self, app_name: &str, deleted_paths: &[PathBuf]) {
        self.remove_deleted_paths(deleted_paths);
        self.marked_apps.remove(app_name);
        self.apps.retain(|a| a.name != app_name);
        if self.selected_app_name.as_deref() == Some(app_name) {
            self.selected_app_name = None;
        }
        self.clamp_cursor();
    }
}

mod actions_prep;
mod filter;
mod input;
#[cfg(test)]
mod tests;

use filter::*;
