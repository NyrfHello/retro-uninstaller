use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::cell::RefCell;
use std::cmp::Ordering;
use std::collections::{BTreeSet, BinaryHeap, HashMap};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::backup::{BackupSummary, plan_backup_prune};
use crate::config::{Config, ThemeName};
use crate::disktree::size::path_size;
use crate::disktree::{is_preserved_toolchain_cache, is_user_cache_dir};
use crate::paths::SystemPaths;
use crate::pkgmanager::should_query_system_owner;
use crate::process::{RunningProcess, is_direct_process_match};
use crate::safety::SafetyGuard;
use crate::scanner::references::{ConfigReference, scan_config_references};
use crate::scanner::reverse::{PathRelations, scan_path_references};
use crate::scanner::{Artifact, ArtifactCategory, ScanQuery, SystemHealthScan};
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
            deep_scan: false,
            auto_backup,
            theme: ThemeName::RetroGreen,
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
        }
    }

    fn clear_filter(&mut self) {
        self.filter_query.clear();
        self.filter_active = false;
        self.filter_deep = false;
    }

    fn handle_filter_key(&mut self, key: KeyEvent) -> TuiEffect {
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

    fn toggle_tab(&mut self) -> TuiEffect {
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

    fn go_up(&mut self) -> TuiEffect {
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

    fn refresh_current(&mut self) -> TuiEffect {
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

    fn open_health_entry_info(&mut self, entry: &HealthEntry) {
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

    fn prepare_delete(&mut self, rows: &[DisplayRow], guard: &SafetyGuard) -> TuiEffect {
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

    fn mime_health_entry(&self, r: crate::scanner::references::ConfigReference) -> HealthEntry {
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

    fn filtered_health_items<'a>(&'a self, filter: &ParsedFilter) -> Vec<&'a HealthEntry> {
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

    fn prepare_clean_health(&mut self) -> TuiEffect {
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

    fn filtered_backup_items<'a>(&'a self, filter: &ParsedFilter) -> Vec<&'a BackupSummary> {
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

    fn prepare_restore_backup(&mut self, guard: &SafetyGuard) {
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

    fn prepare_delete_backups(&mut self) -> TuiEffect {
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

    fn prepare_prune_backups(&mut self) {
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

    fn filtered_trash_items<'a>(&'a self, filter: &ParsedFilter) -> Vec<&'a TrashItem> {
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

    fn prepare_restore_trash(&mut self) {
        let items = self.selected_trash_items();
        if !items.is_empty() {
            self.popup = Popup::ConfirmRestoreTrash {
                items,
                confirm_yes: false,
                scroll: 0,
            };
        }
    }

    fn prepare_delete_trash(&mut self) -> TuiEffect {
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

    fn prepare_trash(&mut self, rows: &[DisplayRow], guard: &SafetyGuard) -> TuiEffect {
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

    fn prepare_trim_cache(&mut self, guard: &SafetyGuard) {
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

    fn prepare_purge_app(&mut self, rows: &[DisplayRow]) -> TuiEffect {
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
            self.popup = Popup::ConfirmPurgeApp {
                app: app.clone(),
                confirm_yes: false,
                purge_native: false,
                running_procs: direct_procs,
                stop_running: false,
                references,
                required_by,
                removal_preview,
                clean_mimeapps: false,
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
        self.popup = Popup::ConfirmPurgeBatch {
            apps,
            confirm_yes: false,
            purge_native: false,
            running_procs: direct_procs,
            stop_running: false,
            references,
            required_by,
            removal_preview,
            clean_mimeapps: false,
            scroll: 0,
        };
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SizeCmp {
    Gt,
    Ge,
    Lt,
    Le,
}

impl SizeCmp {
    fn check(self, value: u64, threshold: u64) -> bool {
        match self {
            Self::Gt => value > threshold,
            Self::Ge => value >= threshold,
            Self::Lt => value < threshold,
            Self::Le => value <= threshold,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum TypeFilter {
    Dir,
    File,
    Cache,
    Symlink,
    Orphan,
    Installed,
    Mime,
    Category(ArtifactCategory),
    Manager(String),
}

#[derive(Debug, Clone)]
enum TextMatcher {
    Substring(String),
    Glob(String),
}

impl TextMatcher {
    fn from_lower(token: String) -> Self {
        if token.contains('*') || token.contains('?') {
            Self::Glob(token)
        } else {
            Self::Substring(token)
        }
    }

    fn matches_ci(&self, haystack: &str) -> bool {
        match self {
            Self::Substring(sub) => contains_ci(haystack, sub),
            Self::Glob(pat) => {
                if pat.is_ascii() && haystack.is_ascii() && haystack.len() <= 256 {
                    let mut buf = [0u8; 256];
                    for (dst, b) in buf.iter_mut().zip(haystack.as_bytes()) {
                        *dst = b.to_ascii_lowercase();
                    }
                    glob_matches_ascii(pat.as_bytes(), &buf[..haystack.len()])
                } else {
                    glob_matches(pat, &haystack.to_lowercase())
                }
            }
        }
    }
}

#[derive(Debug, Default)]
struct ParsedFilter {
    terms: Vec<TextMatcher>,
    raw_terms: Vec<String>,
    size_filters: Vec<(SizeCmp, u64)>,
    type_filters: Vec<TypeFilter>,
}

impl ParsedFilter {
    fn parse(raw: &str) -> Self {
        let mut parsed = Self::default();
        for tok in raw.split_whitespace() {
            let lower = if tok.is_ascii() {
                tok.to_ascii_lowercase()
            } else {
                tok.to_lowercase()
            };
            if lower.is_empty() {
                continue;
            }
            if let Some(kind) = lower.strip_prefix("type:")
                && let Some(tf) = parse_type_filter(kind)
            {
                parsed.type_filters.push(tf);
                continue;
            }
            if (lower.starts_with('>') || lower.starts_with('<'))
                && let Some(sf) = parse_size_filter(&lower)
            {
                parsed.size_filters.push(sf);
                continue;
            }
            parsed.raw_terms.push(lower.clone());
            parsed.terms.push(TextMatcher::from_lower(lower));
        }
        parsed
    }

    fn should_run_deep(&self) -> bool {
        !self.size_filters.is_empty()
            || !self.type_filters.is_empty()
            || self
                .raw_terms
                .iter()
                .any(|t| t.chars().filter(|&c| c != '/').count() >= 2)
    }

    fn has_text_terms(&self) -> bool {
        !self.terms.is_empty()
    }

    fn has_slash_terms(&self) -> bool {
        self.raw_terms.iter().any(|t| t.contains('/'))
    }

    fn needs_slash_rel_scratch(&self) -> bool {
        self.terms.iter().zip(&self.raw_terms).any(|(m, raw)| {
            raw.contains('/') && (!matches!(m, TextMatcher::Substring(_)) || raw.ends_with('/'))
        })
    }

    fn matches_fs_meta(&self, node: &FsNode, size_bytes: u64) -> bool {
        if !self
            .size_filters
            .iter()
            .all(|(c, t)| c.check(size_bytes, *t))
        {
            return false;
        }
        for tf in &self.type_filters {
            let ok = match tf {
                TypeFilter::Dir => node.is_dir,
                TypeFilter::File => !node.is_dir && !node.is_symlink,
                TypeFilter::Cache => node.is_cache,
                TypeFilter::Symlink => node.is_symlink,
                _ => false,
            };
            if !ok {
                return false;
            }
        }
        true
    }

    fn matches_fs_flat(&self, node: &FsNode, size_bytes: u64) -> bool {
        if !self.matches_fs_meta(node, size_bytes) {
            return false;
        }
        self.terms.iter().all(|m| m.matches_ci(&node.name))
    }

    fn matches_fs_plain(&self, node: &FsNode, size_bytes: u64) -> bool {
        if !self.matches_fs_meta(node, size_bytes) {
            return false;
        }
        self.terms
            .iter()
            .zip(&self.raw_terms)
            .filter(|(_, raw)| !raw.contains('/'))
            .all(|(m, _)| m.matches_ci(&node.name))
    }

    fn matches_fs_slash_segments(
        &self,
        parent_arena: &[(&str, Option<usize>)],
        dir_slot: Option<usize>,
        leaf_name: &str,
    ) -> bool {
        self.terms
            .iter()
            .zip(&self.raw_terms)
            .filter(|(m, raw)| {
                raw.contains('/') && matches!(m, TextMatcher::Substring(_)) && !raw.ends_with('/')
            })
            .all(|(_, raw)| slash_segments_match_arena(raw, parent_arena, dir_slot, leaf_name))
    }

    fn matches_fs_slash_rel(&self, rel_path: &str) -> bool {
        self.terms
            .iter()
            .zip(&self.raw_terms)
            .filter(|(m, raw)| {
                raw.contains('/') && (!matches!(m, TextMatcher::Substring(_)) || raw.ends_with('/'))
            })
            .all(|(m, raw)| {
                let pat_trimmed = raw.trim_start_matches('/');
                if matches!(m, TextMatcher::Substring(_)) {
                    contains_ci(rel_path, pat_trimmed)
                } else {
                    TextMatcher::from_lower(pat_trimmed.to_string()).matches_ci(rel_path)
                }
            })
    }

    fn deep_match_tier(&self, node_name: &str) -> u8 {
        let mut best = 2u8;
        for (m, raw) in self.terms.iter().zip(&self.raw_terms) {
            if raw.contains('/') || !matches!(m, TextMatcher::Substring(_)) {
                continue;
            }
            if eq_ci(node_name, raw) {
                return 0;
            }
            if starts_with_ci(node_name, raw) {
                best = best.min(1);
            }
        }
        best
    }

    fn matches_app(&self, app: &AppFootprint) -> bool {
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
                TypeFilter::Manager(mgr) => app
                    .manager
                    .split(',')
                    .any(|m| m.trim().eq_ignore_ascii_case(mgr)),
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

    fn matches_artifact(&self, art: &Artifact, fs_tree: Option<&FsNode>, deep: bool) -> bool {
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
                TypeFilter::Dir => art.path.is_dir(),
                TypeFilter::File => art.path.is_file(),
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

    fn matches_trash(&self, item: &TrashItem) -> bool {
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

    fn matches_backup(&self, b: &BackupSummary) -> bool {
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

    fn matches_health(&self, h: &HealthEntry) -> bool {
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

enum ConfirmAction {
    Close,
    Confirm,
    Continue,
}

fn handle_simple_confirm_key(
    code: KeyCode,
    confirm_yes: &mut bool,
    scroll: &mut usize,
    total_items: usize,
    visible_items: usize,
) -> ConfirmAction {
    match code {
        KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('q') => ConfirmAction::Close,
        KeyCode::Up | KeyCode::Char('k') => {
            *scroll = scroll.saturating_sub(1);
            ConfirmAction::Continue
        }
        KeyCode::Down | KeyCode::Char('j') => {
            let max_scroll = total_items.saturating_sub(visible_items);
            if *scroll < max_scroll {
                *scroll += 1;
            }
            ConfirmAction::Continue
        }
        KeyCode::Left | KeyCode::Right | KeyCode::Tab | KeyCode::Char('h') | KeyCode::Char('l') => {
            *confirm_yes = !*confirm_yes;
            ConfirmAction::Continue
        }
        KeyCode::Char('y') | KeyCode::Enter => {
            if code == KeyCode::Enter && !*confirm_yes {
                ConfirmAction::Close
            } else {
                ConfirmAction::Confirm
            }
        }
        _ => ConfirmAction::Continue,
    }
}

fn subtree_matches_all_terms(node: &FsNode, terms: &[TextMatcher]) -> bool {
    let mut stack: Vec<&FsNode> = node.children.iter().collect();
    let mut visited = 0usize;
    while let Some(cur) = stack.pop() {
        visited += 1;
        if visited > 5_000 {
            return false;
        }
        let path_str = cur.path.to_string_lossy();
        if terms.iter().all(|m| m.matches_ci(&path_str)) {
            return true;
        }
        if cur.is_dir {
            for c in &cur.children {
                stack.push(c);
            }
        }
    }
    false
}

fn parse_type_filter(kind: &str) -> Option<TypeFilter> {
    match kind {
        "dir" | "d" | "folder" => Some(TypeFilter::Dir),
        "file" | "f" => Some(TypeFilter::File),
        "cache" | "c" => Some(TypeFilter::Cache),
        "link" | "symlink" | "l" => Some(TypeFilter::Symlink),
        "orphan" | "orphans" => Some(TypeFilter::Orphan),
        "mime" | "mimeapp" | "mimeapps" => Some(TypeFilter::Mime),
        "pkg" | "installed" => Some(TypeFilter::Installed),
        "config" => Some(TypeFilter::Category(ArtifactCategory::Config)),
        "data" => Some(TypeFilter::Category(ArtifactCategory::Data)),
        "sandbox" => Some(TypeFilter::Category(ArtifactCategory::Sandbox)),
        "desktop" => Some(TypeFilter::Category(ArtifactCategory::Desktop)),
        "systemd" => Some(TypeFilter::Category(ArtifactCategory::Systemd)),
        "system" => Some(TypeFilter::Category(ArtifactCategory::System)),
        "dotfile" => Some(TypeFilter::Category(ArtifactCategory::Dotfile)),
        "binary" | "bin" => Some(TypeFilter::Category(ArtifactCategory::Binary)),
        "pacman" | "apt" | "dnf" | "zypper" | "flatpak" | "snap" | "standalone" => {
            Some(TypeFilter::Manager(kind.to_string()))
        }
        _ => None,
    }
}

fn parse_size_filter(token_lower: &str) -> Option<(SizeCmp, u64)> {
    let (cmp, rest) = if let Some(r) = token_lower.strip_prefix(">=") {
        (SizeCmp::Ge, r)
    } else if let Some(r) = token_lower.strip_prefix("<=") {
        (SizeCmp::Le, r)
    } else if let Some(r) = token_lower.strip_prefix('>') {
        (SizeCmp::Gt, r)
    } else {
        let r = token_lower.strip_prefix('<')?;
        (SizeCmp::Lt, r)
    };
    let mut num_end = 0usize;
    for (idx, ch) in rest.char_indices() {
        if ch.is_ascii_digit() || ch == '.' {
            num_end = idx + ch.len_utf8();
        } else {
            break;
        }
    }
    if num_end == 0 {
        return None;
    }
    let val: f64 = rest[..num_end].parse().ok()?;
    if !val.is_finite() || val < 0.0 {
        return None;
    }
    let unit = rest[num_end..].trim();
    let mult: f64 = match unit {
        "" | "b" => 1.0,
        "k" | "kb" | "kib" => 1024.0,
        "m" | "mb" | "mib" => 1024.0 * 1024.0,
        "g" | "gb" | "gib" => 1024.0 * 1024.0 * 1024.0,
        "t" | "tb" | "tib" => 1024.0 * 1024.0 * 1024.0 * 1024.0,
        _ => return None,
    };
    let bytes = val * mult;
    let clamped = if bytes >= u64::MAX as f64 {
        u64::MAX
    } else {
        bytes.round() as u64
    };
    Some((cmp, clamped))
}

fn contains_ci(haystack: &str, pat_lower: &str) -> bool {
    if pat_lower.is_empty() {
        return true;
    }
    if haystack.is_ascii() && pat_lower.is_ascii() {
        let p = pat_lower.as_bytes();
        haystack
            .as_bytes()
            .windows(p.len())
            .any(|w| w.eq_ignore_ascii_case(p))
    } else {
        haystack.to_lowercase().contains(pat_lower)
    }
}

fn slash_segments_match_arena(
    raw_lower: &str,
    parent_arena: &[(&str, Option<usize>)],
    dir_slot: Option<usize>,
    leaf_name: &str,
) -> bool {
    let trimmed = raw_lower.trim_matches('/');
    if trimmed.is_empty() {
        return true;
    }
    let (anc_pat, last_pat) = match trimmed.rsplit_once('/') {
        Some((a, l)) => (a, l),
        None => ("", trimmed),
    };
    if !contains_ci(leaf_name, last_pat) {
        return false;
    }
    if anc_pat.is_empty() {
        return true;
    }
    let mut anc_rev = anc_pat.rsplit('/').filter(|s| !s.is_empty());
    let Some(mut needed) = anc_rev.next() else {
        return true;
    };
    let mut cur = dir_slot;
    while let Some(idx) = cur {
        let (seg, parent) = parent_arena[idx];
        if contains_ci(seg, needed) {
            match anc_rev.next() {
                Some(next_pat) => needed = next_pat,
                None => return true,
            }
        }
        cur = parent;
    }
    false
}

fn eq_ci(haystack: &str, pat_lower: &str) -> bool {
    if haystack.is_ascii() && pat_lower.is_ascii() {
        haystack.eq_ignore_ascii_case(pat_lower)
    } else {
        haystack.to_lowercase() == pat_lower
    }
}

fn starts_with_ci(haystack: &str, pat_lower: &str) -> bool {
    if haystack.is_ascii() && pat_lower.is_ascii() {
        let p = pat_lower.as_bytes();
        haystack.len() >= p.len() && haystack.as_bytes()[..p.len()].eq_ignore_ascii_case(p)
    } else {
        haystack.to_lowercase().starts_with(pat_lower)
    }
}

fn cached_item_from_node(node: &FsNode, size_bytes: u64, display_name: String) -> CachedFsItem {
    CachedFsItem {
        name: display_name,
        path: node.path.clone(),
        size_bytes,
        item_count: node.item_count,
        mtime_secs: node.mtime_secs,
        is_dir: node.is_dir,
        is_symlink: node.is_symlink,
        is_hidden: node.is_hidden,
        is_cache: node.is_cache,
        read_error: node.read_error,
    }
}

fn cmp_fs_user_fields(
    a: &FsNode,
    a_size: u64,
    b: &FsNode,
    b_size: u64,
    sort_field: SortField,
    sort_order: SortOrder,
    dirs_first: bool,
) -> Ordering {
    if dirs_first && a.is_dir != b.is_dir {
        return b.is_dir.cmp(&a.is_dir);
    }
    let primary = match sort_field {
        SortField::Size => a_size.cmp(&b_size),
        SortField::Name => a
            .name
            .bytes()
            .map(|x| x.to_ascii_lowercase())
            .cmp(b.name.bytes().map(|x| x.to_ascii_lowercase())),
        SortField::Items => a.item_count.cmp(&b.item_count),
        SortField::Mtime => a.mtime_secs.cmp(&b.mtime_secs),
    };
    let ordered = match sort_order {
        SortOrder::Asc => primary,
        SortOrder::Desc => primary.reverse(),
    };
    ordered
        .then_with(|| a.name.cmp(&b.name))
        .then_with(|| a.path.cmp(&b.path))
}

fn glob_matches_ascii(pat: &[u8], txt: &[u8]) -> bool {
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star_p, mut star_t) = (None, 0usize);
    while ti < txt.len() {
        if pi < pat.len() && (pat[pi] == b'?' || pat[pi] == txt[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < pat.len() && pat[pi] == b'*' {
            star_p = Some(pi);
            star_t = ti;
            pi += 1;
        } else if let Some(sp) = star_p {
            pi = sp + 1;
            star_t += 1;
            ti = star_t;
        } else {
            return false;
        }
    }
    while pi < pat.len() && pat[pi] == b'*' {
        pi += 1;
    }
    pi == pat.len()
}

fn glob_matches(pattern_lower: &str, text_lower: &str) -> bool {
    let pat: Vec<char> = pattern_lower.chars().collect();
    let txt: Vec<char> = text_lower.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star_p, mut star_t) = (None, 0usize);

    while ti < txt.len() {
        if pi < pat.len() && (pat[pi] == '?' || pat[pi] == txt[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < pat.len() && pat[pi] == '*' {
            star_p = Some(pi);
            star_t = ti;
            pi += 1;
        } else if let Some(sp) = star_p {
            pi = sp + 1;
            star_t += 1;
            ti = star_t;
        } else {
            return false;
        }
    }
    while pi < pat.len() && pat[pi] == '*' {
        pi += 1;
    }
    pi == pat.len()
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

        st.handle_key(key(KeyCode::Char('h')), &guard);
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

        // Deleting a parent directory clears any marked descendants underneath it
        let discord_cache = st.paths.cache_dir.join("discord");
        let other_keep = st.paths.cache_dir.join("other/keep.bin");
        st.marked.insert(discord_cache.join("Cache/a.bin"));
        st.marked.insert(other_keep.clone());
        st.remove_deleted_paths(&[discord_cache]);
        assert_eq!(st.marked.len(), 1);
        assert!(st.marked.contains(&other_keep));

        // Marking native package uninstalled zeroes pkg_bytes so remove_deleted_paths drops empty orphan
        st.apps.push(crate::ui::tui::scanner_bg::AppFootprint {
            name: "pkg-only".into(),
            manager: "pacman".into(),
            is_orphan: false,
            packages: vec![],
            artifacts: vec![],
            pkg_bytes: 50_000,
            residual_bytes: 0,
            total_bytes: 50_000,
        });
        st.mark_app_packages_uninstalled("pkg-only");
        st.remove_deleted_paths(&[]);
        assert!(!st.apps.iter().any(|a| a.name == "pkg-only"));

        // Partial multi-manager uninstall preserves remaining packages and updates manager/pkg_bytes
        st.apps.push(crate::ui::tui::scanner_bg::AppFootprint {
            name: "multi".into(),
            manager: "pacman,flatpak".into(),
            is_orphan: false,
            packages: vec![
                crate::pkgmanager::InstalledPackage {
                    manager: "pacman",
                    canonical_id: "multi".into(),
                    display_name: "multi".into(),
                    extra_identifiers: vec![],
                    uninstall_cmd: vec![],
                    standalone_paths: vec![],
                    installed_size_bytes: 30_000,
                },
                crate::pkgmanager::InstalledPackage {
                    manager: "flatpak",
                    canonical_id: "org.example.Multi".into(),
                    display_name: "Multi".into(),
                    extra_identifiers: vec![],
                    uninstall_cmd: vec![],
                    standalone_paths: vec![],
                    installed_size_bytes: 70_000,
                },
            ],
            artifacts: vec![],
            pkg_bytes: 100_000,
            residual_bytes: 5_000,
            total_bytes: 105_000,
        });
        st.mark_package_uninstalled("multi", "pacman", "multi");
        let rem = st.apps.iter().find(|a| a.name == "multi").unwrap();
        assert_eq!(rem.manager, "flatpak");
        assert!(!rem.is_orphan);
        assert_eq!(rem.pkg_bytes, 70_000);
        assert_eq!(rem.total_bytes, 75_000);
        st.mark_package_uninstalled("multi", "flatpak", "org.example.Multi");
        let orphan = st.apps.iter().find(|a| a.name == "multi").unwrap();
        assert_eq!(orphan.manager, "orphan");
        assert!(orphan.is_orphan);
        assert_eq!(orphan.pkg_bytes, 0);
        assert_eq!(orphan.total_bytes, 5_000);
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
                installed_size_bytes: 0,
            }],
            artifacts: vec![],
            pkg_bytes: 0,
            residual_bytes: 0,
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
            pkg_bytes: 0,
            residual_bytes: 2048,
            total_bytes: 2048,
        }];

        // Open app -> inside Apps / discord
        st.handle_key(key(KeyCode::Enter), &guard);
        assert_eq!(st.active_tab, ViewTab::Apps);
        assert_eq!(st.selected_app_name.as_deref(), Some("discord"));

        // Press 'h' at Apps / discord -> returns to Apps list
        st.handle_key(key(KeyCode::Char('h')), &guard);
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

        // Press 'h' inside Cache subdir -> returns to art_dir inside Files
        st.handle_key(key(KeyCode::Char('h')), &guard);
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
                pkg_bytes: 0,
                residual_bytes: 300,
                total_bytes: 300,
            },
            AppFootprint {
                name: "steam".into(),
                manager: "native".into(),
                is_orphan: false,
                packages: vec![],
                artifacts: vec![],
                pkg_bytes: 0,
                residual_bytes: 0,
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
    fn f_activates_search_filters_files_and_apps_and_esc_clears_before_going_up() {
        use crate::scanner::{Artifact, ArtifactCategory};
        use crate::ui::tui::scanner_bg::AppFootprint;

        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let guard = SafetyGuard::new(&paths, &Config::default());
        let root = paths.home.join("work");
        let mut st = TuiState::new(root.clone(), ViewTab::Files, true, paths.clone());
        st.fs_scanning = false;
        st.fs_tree = Some(sample_tree(&root));

        // Enter subdir 'sub' then trigger search via 'f'
        st.handle_key(key(KeyCode::Enter), &guard);
        assert_eq!(st.fs_trail, vec![root.join("sub")]);

        st.search_cursor_on = false;
        st.handle_key(key(KeyCode::Char('f')), &guard);
        assert!(st.filter_active);
        assert!(st.search_cursor_on);

        st.handle_key(
            KeyEvent::new(KeyCode::Char('x'), KeyModifiers::CONTROL),
            &guard,
        );
        assert!(st.filter_query.is_empty());

        st.search_cursor_on = false;
        for ch in "inny".chars() {
            st.handle_key(key(KeyCode::Char(ch)), &guard);
        }
        assert!(st.search_cursor_on);
        assert_eq!(st.filter_query, "inny");
        assert_eq!(st.visible_row_count(), 1); // only Parent row

        st.handle_key(key(KeyCode::Backspace), &guard);
        st.handle_key(key(KeyCode::Char('e')), &guard);
        st.handle_key(key(KeyCode::Char('r')), &guard);
        assert_eq!(st.filter_query, "inner");
        assert_eq!(st.visible_row_count(), 2); // Parent + inner.bin

        // Enter commits search while staying filtered; first Esc clears search without leaving subdir
        st.handle_key(key(KeyCode::Enter), &guard);
        assert!(!st.filter_active);
        assert_eq!(st.filter_query, "inner");
        st.handle_key(key(KeyCode::Esc), &guard);
        assert!(st.filter_query.is_empty());
        assert_eq!(st.fs_trail, vec![root.join("sub")]);

        // Second Esc goes up to parent now that search query is clear
        st.handle_key(key(KeyCode::Esc), &guard);
        assert!(st.fs_trail.is_empty());

        // Switching to Apps: 'f' / '/' searches by app name, manager, or is_orphan flag and filters artifacts inside app
        st.active_tab = ViewTab::Apps;
        st.apps_scanning = false;
        st.apps_loaded = true;
        st.apps = vec![
            AppFootprint {
                name: "discord".into(),
                manager: "flatpak".into(),
                is_orphan: false,
                packages: vec![],
                artifacts: vec![
                    Artifact {
                        category: ArtifactCategory::Config,
                        path: paths.config_dir.join("discord"),
                        size_bytes: 50,
                        reason: "cfg".into(),
                    },
                    Artifact {
                        category: ArtifactCategory::Cache,
                        path: paths.cache_dir.join("discord"),
                        size_bytes: 50,
                        reason: "cache".into(),
                    },
                ],
                pkg_bytes: 0,
                residual_bytes: 100,
                total_bytes: 100,
            },
            AppFootprint {
                name: "ghost-app".into(),
                manager: "apt".into(),
                is_orphan: true,
                packages: vec![],
                artifacts: vec![],
                pkg_bytes: 0,
                residual_bytes: 50,
                total_bytes: 50,
            },
        ];

        st.handle_key(key(KeyCode::Char('f')), &guard);
        for ch in "flat".chars() {
            st.handle_key(key(KeyCode::Char(ch)), &guard);
        }
        assert_eq!(st.visible_row_count(), 1);
        assert!(matches!(
            &st.visible_rows()[0],
            DisplayRow::App { name, .. } if name == "discord"
        ));

        // '/' alias activates search and 'orphan' matches is_orphan=true regardless of manager label,
        // while single-letter queries like 'n' do not accidentally match unrelated orphans
        st.handle_key(key(KeyCode::Esc), &guard);
        st.handle_key(key(KeyCode::Char('/')), &guard);
        assert!(st.filter_active);
        st.handle_key(key(KeyCode::Char('n')), &guard);
        assert_eq!(st.visible_row_count(), 0);
        st.handle_key(key(KeyCode::Backspace), &guard);
        for ch in "orphan".chars() {
            st.handle_key(key(KeyCode::Char(ch)), &guard);
        }
        assert_eq!(st.visible_row_count(), 1);
        assert!(matches!(
            &st.visible_rows()[0],
            DisplayRow::App { name, .. } if name == "ghost-app"
        ));

        // Inside Apps / discord, 'f' filters AppArtifact paths
        st.handle_key(key(KeyCode::Esc), &guard);
        st.handle_key(key(KeyCode::Enter), &guard);
        assert_eq!(st.selected_app_name.as_deref(), Some("discord"));
        st.handle_key(key(KeyCode::Char('f')), &guard);
        for ch in "cache".chars() {
            st.handle_key(key(KeyCode::Char(ch)), &guard);
        }
        assert_eq!(st.visible_row_count(), 2); // Parent + cache artifact
        assert!(matches!(
            &st.visible_rows()[1],
            DisplayRow::AppArtifact {
                category: ArtifactCategory::Cache,
                ..
            }
        ));
    }

    #[test]
    fn deep_find_searches_nested_subdirs_supports_filters_live_nav_and_dives_in() {
        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let guard = SafetyGuard::new(&paths, &Config::default());
        let root = paths.home.join("work");

        let mut tree = sample_tree(&root);
        // Inject a deeper directory inside `sub` plus a hidden nested dir `.secret/hidden-target.txt`
        tree.children[1].children.push(FsNode {
            name: "deep".into(),
            path: root.join("sub/deep"),
            apparent_size: 2048,
            disk_usage: 2048,
            item_count: 2,
            mtime_secs: 450,
            is_dir: true,
            is_symlink: false,
            is_hidden: false,
            is_cache: false,
            read_error: false,
            children: vec![FsNode {
                name: "target.txt".into(),
                path: root.join("sub/deep/target.txt"),
                apparent_size: 2048,
                disk_usage: 2048,
                item_count: 1,
                mtime_secs: 450,
                is_dir: false,
                is_symlink: false,
                is_hidden: false,
                is_cache: false,
                read_error: false,
                children: vec![],
            }],
        });
        tree.children[2].children.push(FsNode {
            name: "hidden-target.txt".into(),
            path: root.join(".cache/hidden-target.txt"),
            apparent_size: 4096,
            disk_usage: 4096,
            item_count: 1,
            mtime_secs: 450,
            is_dir: false,
            is_symlink: false,
            is_hidden: false,
            is_cache: false,
            read_error: false,
            children: vec![],
        });

        let mut st = TuiState::new(root.clone(), ViewTab::Files, true, paths);
        st.fs_scanning = false;
        st.show_hidden = false;
        st.fs_tree = Some(tree);
        assert!(!st.filter_deep);

        // From root, 'f' defaults to flat; Ctrl+f enables deep find to locate sub/deep/target.txt
        st.handle_key(key(KeyCode::Char('f')), &guard);
        assert!(!st.filter_deep);
        st.handle_key(
            KeyEvent::new(KeyCode::Char('f'), KeyModifiers::CONTROL),
            &guard,
        );
        for ch in "target".chars() {
            st.handle_key(key(KeyCode::Char(ch)), &guard);
        }
        assert!(st.filter_deep);
        let rows = st.visible_rows();
        assert_eq!(rows.len(), 1);
        assert!(matches!(
            &rows[0],
            DisplayRow::FsChild { name, path, .. }
                if name == "sub/deep/target.txt" && path == &root.join("sub/deep/target.txt")
        ));

        // Info ('i') works on nested search results by committing query or pressing Esc? Test 'i' after Enter commits query!
        st.handle_key(key(KeyCode::Enter), &guard); // commits search bar while staying filtered
        assert!(!st.filter_active);
        st.handle_key(key(KeyCode::Char('i')), &guard);
        match st.popup {
            Popup::Info(ref info) => {
                assert_eq!(info.apparent_size, 2048);
                assert_eq!(info.kind, "Regular File");
            }
            ref other => panic!("expected Popup::Info for nested file, got {other:?}"),
        }
        st.handle_key(key(KeyCode::Esc), &guard);

        // Enter on nested file jumps into its parent directory (sub/deep), clears filter, and selects target.txt
        st.handle_key(key(KeyCode::Enter), &guard);
        assert_eq!(st.fs_trail, vec![root.join("sub"), root.join("sub/deep")]);
        assert!(st.filter_query.is_empty());
        assert!(!st.filter_deep);
        let rows_after_jump = st.visible_rows();
        assert!(matches!(
            rows_after_jump.get(st.cursor),
            Some(DisplayRow::FsChild { path, .. }) if path == &root.join("sub/deep/target.txt")
        ));

        // Go back to root, open deep search via Ctrl+f, test Ctrl+f toggles flat mode and Ctrl+w / Ctrl+u + Up/Down work live
        st.handle_key(key(KeyCode::Esc), &guard);
        st.handle_key(key(KeyCode::Esc), &guard);
        assert!(st.fs_trail.is_empty());

        st.handle_key(
            KeyEvent::new(KeyCode::Char('f'), KeyModifiers::CONTROL),
            &guard,
        );
        assert!(st.filter_active && st.filter_deep);
        for ch in "*.txt >1k".chars() {
            st.handle_key(key(KeyCode::Char(ch)), &guard);
        }
        assert_eq!(st.visible_row_count(), 1); // target.txt (2048 > 1k), excludes small.txt (512 <= 1k)
        st.handle_key(
            KeyEvent::new(KeyCode::Char('f'), KeyModifiers::CONTROL),
            &guard,
        );
        assert!(!st.filter_deep);
        assert_eq!(st.visible_row_count(), 0); // flat mode only checks immediate children (small.txt is <= 1k)
        st.handle_key(
            KeyEvent::new(KeyCode::Char('f'), KeyModifiers::CONTROL),
            &guard,
        );
        assert!(st.filter_deep);

        // Ctrl+w pops ">1k", exposing both target.txt (2048) and small.txt (500); Down moves cursor live while typing
        st.handle_key(
            KeyEvent::new(KeyCode::Char('w'), KeyModifiers::CONTROL),
            &guard,
        );
        assert_eq!(st.filter_query, "*.txt ");
        assert_eq!(st.visible_row_count(), 2);
        assert_eq!(st.cursor, 0);
        st.handle_key(key(KeyCode::Down), &guard);
        assert_eq!(st.cursor, 1);
        st.handle_key(key(KeyCode::Up), &guard);
        assert_eq!(st.cursor, 0);

        // Ctrl+u clears query cleanly while keeping filter active, and type:dir filters directories
        st.handle_key(
            KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL),
            &guard,
        );
        assert!(st.filter_query.is_empty());
        assert!(st.filter_active);
        for ch in "type:dir deep".chars() {
            st.handle_key(key(KeyCode::Char(ch)), &guard);
        }
        assert_eq!(st.visible_row_count(), 1);
        st.handle_key(key(KeyCode::Enter), &guard); // commit search
        st.handle_key(key(KeyCode::Enter), &guard); // dive directly into nested `sub/deep` dir
        assert_eq!(st.fs_trail, vec![root.join("sub"), root.join("sub/deep")]);
    }

    #[test]
    fn root_scan_esc_climbs_to_slash_without_rescan_and_tilde_or_artifact_reuses_tree() {
        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let guard = SafetyGuard::new(&paths, &Config::default());

        // Construct a mock `/` tree containing `/home/tester/work` and `/var/log/mytool`
        let fs_root = PathBuf::from("/");
        let home_dir = paths.home.clone();
        let work_dir = home_dir.join("work");
        let app_cfg = paths.config_dir.join("mytool");
        std::fs::create_dir_all(&app_cfg).unwrap();

        let tree = FsNode {
            name: "/".into(),
            path: fs_root.clone(),
            apparent_size: 9000,
            disk_usage: 9216,
            item_count: 5,
            mtime_secs: 100,
            is_dir: true,
            is_symlink: false,
            is_hidden: false,
            is_cache: false,
            read_error: false,
            children: vec![FsNode {
                name: "sandbox".into(),
                path: dir.path().to_path_buf(),
                apparent_size: 9000,
                disk_usage: 9216,
                item_count: 4,
                mtime_secs: 100,
                is_dir: true,
                is_symlink: false,
                is_hidden: false,
                is_cache: false,
                read_error: false,
                children: vec![
                    FsNode {
                        name: "home".into(),
                        path: home_dir.clone(),
                        apparent_size: 5000,
                        disk_usage: 5120,
                        item_count: 2,
                        mtime_secs: 100,
                        is_dir: true,
                        is_symlink: false,
                        is_hidden: false,
                        is_cache: false,
                        read_error: false,
                        children: vec![FsNode {
                            name: "work".into(),
                            path: work_dir.clone(),
                            apparent_size: 5000,
                            disk_usage: 5120,
                            item_count: 1,
                            mtime_secs: 100,
                            is_dir: true,
                            is_symlink: false,
                            is_hidden: false,
                            is_cache: false,
                            read_error: false,
                            children: vec![],
                        }],
                    },
                    FsNode {
                        name: "config".into(),
                        path: paths.config_dir.clone(),
                        apparent_size: 4000,
                        disk_usage: 4096,
                        item_count: 2,
                        mtime_secs: 100,
                        is_dir: true,
                        is_symlink: false,
                        is_hidden: false,
                        is_cache: false,
                        read_error: false,
                        children: vec![FsNode {
                            name: "mytool".into(),
                            path: app_cfg.clone(),
                            apparent_size: 4000,
                            disk_usage: 4096,
                            item_count: 1,
                            mtime_secs: 100,
                            is_dir: true,
                            is_symlink: false,
                            is_hidden: false,
                            is_cache: false,
                            read_error: false,
                            children: vec![],
                        }],
                    },
                ],
            }],
        };

        let mut st = TuiState::new(fs_root.clone(), ViewTab::Files, true, paths.clone());
        st.fs_scanning = false;
        st.fs_tree = Some(tree);
        assert!(st.navigate_to_fs_path(&work_dir));
        assert_eq!(st.current_dir_path(), work_dir);

        // Esc climbs up step-by-step all the way to `/` with zero TuiEffect::StartFsScan
        while !st.fs_trail.is_empty() {
            let eff = st.handle_key(key(KeyCode::Esc), &guard);
            assert!(matches!(eff, TuiEffect::None));
        }
        assert_eq!(st.current_dir_path(), fs_root);
        assert!(matches!(
            st.handle_key(key(KeyCode::Esc), &guard),
            TuiEffect::None
        ));

        // '~' jumps directly to home in the loaded '/' tree without rescanning
        let tilde_eff = st.handle_key(key(KeyCode::Char('~')), &guard);
        assert!(matches!(tilde_eff, TuiEffect::None));
        assert_eq!(st.current_dir_path(), home_dir);

        // Enter on AppArtifact dir reuses `fs_tree` cleanly and Esc returns to Apps
        use crate::scanner::{Artifact, ArtifactCategory};
        use crate::ui::tui::scanner_bg::AppFootprint;
        st.apps_loaded = true;
        st.apps = vec![AppFootprint {
            name: "mytool".into(),
            manager: "pacman".into(),
            is_orphan: false,
            packages: vec![],
            artifacts: vec![Artifact {
                category: ArtifactCategory::Config,
                path: app_cfg.clone(),
                size_bytes: 4096,
                reason: "cfg".into(),
            }],
            pkg_bytes: 0,
            residual_bytes: 4096,
            total_bytes: 4096,
        }];
        st.handle_key(key(KeyCode::Tab), &guard);
        st.handle_key(key(KeyCode::Enter), &guard); // enter mytool
        let art_row = st
            .visible_rows()
            .iter()
            .position(|r| matches!(r, DisplayRow::AppArtifact { .. }))
            .unwrap();
        st.cursor = art_row;
        let dive_eff = st.handle_key(key(KeyCode::Enter), &guard);
        assert!(matches!(dive_eff, TuiEffect::None));
        assert_eq!(st.active_tab, ViewTab::Files);
        assert_eq!(st.current_dir_path(), app_cfg);
        assert_eq!(st.scan_root, fs_root);
        let back_eff = st.handle_key(key(KeyCode::Esc), &guard);
        assert!(matches!(back_eff, TuiEffect::None));
        assert_eq!(st.active_tab, ViewTab::Apps);
    }

    #[test]
    fn apps_multi_mark_batch_purge_mimeapps_toggle_deep_scan_and_toolchain_cache_trim() {
        use crate::pkgmanager::InstalledPackage;
        use crate::scanner::references::ConfigReference;
        use crate::scanner::{Artifact, ArtifactCategory};
        use crate::ui::tui::scanner_bg::{AppFootprint, scan_fs_sync};
        use std::sync::atomic::AtomicBool;

        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let guard = SafetyGuard::new(&paths, &Config::default());

        // Background fs_scanning=true while on ViewTab::Apps must NOT block Apps navigation/keys
        let mut st = TuiState::new(PathBuf::from("/"), ViewTab::Apps, true, paths.clone());
        st.fs_scanning = true;
        st.apps_scanning = false;
        st.apps_loaded = true;
        st.apps = vec![
            AppFootprint {
                name: "alpha".into(),
                manager: "pacman".into(),
                is_orphan: false,
                packages: vec![InstalledPackage {
                    manager: "pacman",
                    canonical_id: "alpha-bin".into(),
                    display_name: "Alpha Player".into(),
                    extra_identifiers: vec!["alpha-media".into()],
                    uninstall_cmd: vec![],
                    standalone_paths: vec![],
                    installed_size_bytes: 100,
                }],
                artifacts: vec![Artifact {
                    category: ArtifactCategory::Config,
                    path: paths.config_dir.join("alpha"),
                    size_bytes: 50,
                    reason: "cfg".into(),
                }],
                pkg_bytes: 100,
                residual_bytes: 50,
                total_bytes: 150,
            },
            AppFootprint {
                name: "beta".into(),
                manager: "flatpak".into(),
                is_orphan: false,
                packages: vec![],
                artifacts: vec![],
                pkg_bytes: 200,
                residual_bytes: 0,
                total_bytes: 200,
            },
        ];

        // Richer Apps search matches extra_identifiers + display_name + type:filter
        st.handle_key(key(KeyCode::Char('f')), &guard);
        for ch in "alpha-media".chars() {
            st.handle_key(key(KeyCode::Char(ch)), &guard);
        }
        assert_eq!(st.visible_row_count(), 1);
        st.handle_key(key(KeyCode::Esc), &guard);

        // Space marks multiple apps and 'd' emits PrepareBatchPurge with full preflight deps/procs/refs
        st.handle_key(key(KeyCode::Char(' ')), &guard);
        assert_eq!(st.cursor, 1);
        st.handle_key(key(KeyCode::Char(' ')), &guard);
        assert_eq!(st.marked_apps.len(), 2);
        let batch_eff = st.handle_key(key(KeyCode::Char('d')), &guard);
        let batch_names = match batch_eff {
            TuiEffect::PrepareBatchPurge { app_names } => app_names,
            other => panic!("expected PrepareBatchPurge, got {other:?}"),
        };
        assert_eq!(batch_names.len(), 2);
        st.open_confirm_purge_batch_with_deps(
            &batch_names,
            vec![RunningProcess {
                pid: 4242,
                comm: "alpha".into(),
                cmdline: "/usr/bin/alpha".into(),
            }],
            vec!["desktop-meta".into()],
            vec!["alpha-bin (100 B)".into()],
        );
        match st.popup {
            Popup::ConfirmPurgeBatch {
                ref apps,
                ref running_procs,
                ref required_by,
                stop_running,
                ..
            } => {
                assert_eq!(apps.len(), 2);
                assert_eq!(running_procs.len(), 1);
                assert_eq!(required_by, &vec!["desktop-meta".to_string()]);
                assert!(!stop_running);
            }
            ref other => panic!("expected ConfirmPurgeBatch, got {other:?}"),
        }
        st.handle_key(key(KeyCode::Char('k')), &guard);
        match st.popup {
            Popup::ConfirmPurgeBatch { stop_running, .. } => assert!(stop_running),
            _ => unreachable!(),
        }
        st.handle_key(key(KeyCode::Esc), &guard);

        // ConfirmPurgeApp 'r' toggles clean_mimeapps when mimeapps reference is present
        st.popup = Popup::ConfirmPurgeApp {
            app: st.apps[0].clone(),
            confirm_yes: false,
            purge_native: true,
            running_procs: vec![],
            stop_running: false,
            references: vec![ConfigReference {
                path: paths.config_dir.join("mimeapps.list"),
                line_number: 3,
                line_preview: "text/plain=alpha.desktop".into(),
                is_mimeapps: true,
            }],
            required_by: vec!["meta-pkg".into()],
            removal_preview: vec!["alpha-bin (100 B)".into()],
            clean_mimeapps: false,
            scroll: 0,
        };
        st.handle_key(key(KeyCode::Char('r')), &guard);
        match st.popup {
            Popup::ConfirmPurgeApp { clean_mimeapps, .. } => assert!(clean_mimeapps),
            _ => unreachable!(),
        }
        st.handle_key(key(KeyCode::Esc), &guard);

        // SettingItem::DeepScan toggles deep_scan and emits StartAppsScan when on Apps
        st.handle_key(key(KeyCode::Char('z')), &guard);
        let deep_idx = SETTING_ITEMS
            .iter()
            .position(|item| *item == SettingItem::DeepScan)
            .unwrap();
        st.popup = Popup::Settings { cursor: deep_idx };
        let eff = st.handle_key(key(KeyCode::Char(' ')), &guard);
        assert!(st.deep_scan);
        assert!(matches!(eff, TuiEffect::StartAppsScan));
        st.popup = Popup::None;

        // T (Trim Cache) preserves huggingface/yay/torch caches while still targeting mesa cache
        std::fs::create_dir_all(paths.cache_dir.join("mesa")).unwrap();
        std::fs::write(paths.cache_dir.join("mesa/shader.bin"), b"123").unwrap();
        std::fs::create_dir_all(paths.cache_dir.join("huggingface/hub")).unwrap();
        std::fs::write(paths.cache_dir.join("huggingface/hub/weights.bin"), b"456").unwrap();
        std::fs::create_dir_all(paths.cache_dir.join("yay/pkg")).unwrap();
        std::fs::write(paths.cache_dir.join("yay/pkg/a.zst"), b"789").unwrap();

        let cancel = AtomicBool::new(false);
        let cache_tree = scan_fs_sync(&paths.home, &paths, &cancel, &mut |_| {}).unwrap();
        st.active_tab = ViewTab::Files;
        st.fs_scanning = false;
        st.fs_tree = Some(cache_tree);
        st.handle_key(key(KeyCode::Char('T')), &guard);
        match st.popup {
            Popup::ConfirmDelete { ref targets, .. } => {
                assert_eq!(targets, &vec![paths.cache_dir.join("mesa")]);
            }
            ref other => panic!("expected ConfirmDelete for mesa only, got {other:?}"),
        }
    }

    #[test]
    fn ctrl_h_r_t_open_separate_tool_screens_and_tab_or_esc_returns() {
        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let guard = SafetyGuard::new(&paths, &Config::default());
        let root = paths.home.join("work");
        let mut st = TuiState::new(root.clone(), ViewTab::Files, true, paths);
        st.fs_scanning = false;
        st.fs_tree = Some(sample_tree(&root));

        assert_eq!(st.active_screen, None);

        // Ctrl+h opens Health separately and emits StartHealthScan without changing ViewTab
        let eff_h = st.handle_key(
            KeyEvent::new(KeyCode::Char('h'), KeyModifiers::CONTROL),
            &guard,
        );
        assert_eq!(st.active_screen, Some(ToolScreen::Health));
        assert_eq!(st.active_tab, ViewTab::Files);
        assert!(matches!(eff_h, TuiEffect::StartHealthScan));

        // Esc while Health scan is active cancels scan and returns to Browser; when loaded, returns TuiEffect::None
        let esc_eff = st.handle_key(key(KeyCode::Esc), &guard);
        assert_eq!(st.active_screen, None);
        assert!(matches!(esc_eff, TuiEffect::CancelScan));
        st.health_loaded = true;
        st.handle_key(
            KeyEvent::new(KeyCode::Char('h'), KeyModifiers::CONTROL),
            &guard,
        );
        let esc_done = st.handle_key(key(KeyCode::Esc), &guard);
        assert_eq!(st.active_screen, None);
        assert!(matches!(esc_done, TuiEffect::None));

        // Ctrl+r opens Restore and emits LoadBackups
        let eff_r = st.handle_key(
            KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL),
            &guard,
        );
        assert_eq!(st.active_screen, Some(ToolScreen::Restore));
        assert!(matches!(eff_r, TuiEffect::LoadBackups));

        // Ctrl+t jumps straight to Trash cleanly and Tab returns to Files/Apps browser
        let eff_t = st.handle_key(
            KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL),
            &guard,
        );
        assert_eq!(st.active_screen, Some(ToolScreen::Trash));
        assert!(matches!(eff_t, TuiEffect::LoadTrash));

        let tab_eff = st.handle_key(key(KeyCode::Tab), &guard);
        assert_eq!(st.active_screen, None);
        assert_eq!(st.active_tab, ViewTab::Files);
        assert!(matches!(tab_eff, TuiEffect::None));

        // Lowercase h/t/b keep their original ncdu bindings in Browser
        st.handle_key(key(KeyCode::Enter), &guard); // enter sub
        assert_eq!(st.fs_trail, vec![root.join("sub")]);
        st.handle_key(key(KeyCode::Char('h')), &guard);
        assert!(st.fs_trail.is_empty());
        assert!(!st.dirs_first);
        st.handle_key(key(KeyCode::Char('t')), &guard);
        assert!(st.dirs_first);
        let shell_eff = st.handle_key(key(KeyCode::Char('b')), &guard);
        assert!(matches!(shell_eff, TuiEffect::SpawnShell(_)));
    }

    #[test]
    fn x_key_opens_confirm_trash_enforces_guard_and_trash_screen_supports_restore_delete_empty() {
        use crate::pkgmanager::InstalledPackage;
        use crate::scanner::{Artifact, ArtifactCategory};
        use crate::trash::TrashItem;
        use crate::ui::tui::scanner_bg::AppFootprint;

        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let guard = SafetyGuard::new(&paths, &Config::default());
        let root = paths.home.join("work");
        let mut st = TuiState::new(root.clone(), ViewTab::Files, true, paths.clone());
        st.fs_scanning = false;
        st.fs_tree = Some(sample_tree(&root));

        // Pressing 'x' on small.txt opens ConfirmTrash without auto_backup prompt, 'y' -> ExecuteTrash
        st.handle_key(key(KeyCode::Char('j')), &guard); // move to small.txt or sub
        st.handle_key(key(KeyCode::Char('x')), &guard);
        match st.popup {
            Popup::ConfirmTrash { ref targets, .. } => assert_eq!(targets.len(), 1),
            ref other => panic!("expected ConfirmTrash, got {other:?}"),
        }
        let trash_eff = st.handle_key(key(KeyCode::Char('y')), &guard);
        assert!(matches!(trash_eff, TuiEffect::ExecuteTrash { .. }));

        // Pressing 'x' inside Trash dir itself is blocked by SafetyGuard/trash guardrail
        let trash_path = crate::trash::trash_dir(&paths);
        st.marked.clear();
        st.marked.insert(trash_path.clone());
        st.handle_key(key(KeyCode::Char('x')), &guard);
        assert!(matches!(st.popup, Popup::Notice { is_error: true, .. }));
        st.popup = Popup::None;
        st.marked.clear();

        // Switch to Apps via Tab: on top-level Apps with native package + no standalone/residuals -> Notice pointing to 'p' Purge
        st.handle_key(key(KeyCode::Tab), &guard);
        st.apps_scanning = false;
        st.apps_loaded = true;
        st.apps = vec![AppFootprint {
            name: "pure-pkg".into(),
            manager: "pacman".into(),
            is_orphan: false,
            packages: vec![InstalledPackage {
                manager: "pacman",
                canonical_id: "pure-pkg".into(),
                display_name: "PurePkg".into(),
                extra_identifiers: vec![],
                uninstall_cmd: vec![],
                standalone_paths: vec![],
                installed_size_bytes: 500,
            }],
            artifacts: vec![],
            pkg_bytes: 500,
            residual_bytes: 0,
            total_bytes: 500,
        }];
        st.handle_key(key(KeyCode::Char('x')), &guard);
        assert!(matches!(st.popup, Popup::Notice { .. }));
        st.popup = Popup::None;

        // Open Trash screen (^t): filter, mark, restore, permanently delete, empty
        st.trash_items = vec![
            TrashItem {
                id: "old.txt".into(),
                data_path: trash_path.join("files/old.txt"),
                info_path: trash_path.join("info/old.txt.trashinfo"),
                original_path: paths.home.join("old.txt"),
                deletion_date: "2026-12-08T01:00:00".into(),
                deleted_unix_secs: 100,
                size_bytes: 64,
                is_dir: false,
                is_symlink: false,
            },
            TrashItem {
                id: "keep.dir".into(),
                data_path: trash_path.join("files/keep.dir"),
                info_path: trash_path.join("info/keep.dir.trashinfo"),
                original_path: paths.home.join("keep.dir"),
                deletion_date: "2026-12-08T02:00:00".into(),
                deleted_unix_secs: 200,
                size_bytes: 256,
                is_dir: true,
                is_symlink: false,
            },
        ];
        st.handle_key(
            KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL),
            &guard,
        );
        assert_eq!(st.active_screen, Some(ToolScreen::Trash));
        assert_eq!(st.visible_row_count(), 2);

        // Space marks first row and advances cursor
        st.handle_key(key(KeyCode::Char(' ')), &guard);
        assert_eq!(st.marked_trash.len(), 1);
        assert_eq!(st.cursor, 1);

        // Enter / R opens ConfirmRestoreTrash; 'y' -> ExecuteTrashRestore
        st.handle_key(key(KeyCode::Enter), &guard);
        assert!(matches!(st.popup, Popup::ConfirmRestoreTrash { .. }));
        let res_eff = st.handle_key(key(KeyCode::Char('y')), &guard);
        assert!(matches!(res_eff, TuiEffect::ExecuteTrashRestore { .. }));

        // 'd' opens ConfirmDeleteTrash; 'y' -> ExecuteTrashDelete
        st.handle_key(key(KeyCode::Char('d')), &guard);
        assert!(matches!(st.popup, Popup::ConfirmDeleteTrash { .. }));
        let del_eff = st.handle_key(key(KeyCode::Char('y')), &guard);
        assert!(matches!(del_eff, TuiEffect::ExecuteTrashDelete { .. }));

        // 'E' opens ConfirmEmptyTrash; 'y' -> ExecuteEmptyTrash
        st.handle_key(key(KeyCode::Char('E')), &guard);
        assert!(matches!(st.popup, Popup::ConfirmEmptyTrash { .. }));
        let emp_eff = st.handle_key(key(KeyCode::Char('y')), &guard);
        assert!(matches!(emp_eff, TuiEffect::ExecuteEmptyTrash));

        // AppArtifact also supports 'x' -> ConfirmTrash
        st.handle_key(key(KeyCode::Esc), &guard);
        let cfg_art = paths.config_dir.join("someapp");
        st.apps[0].artifacts.push(Artifact {
            category: ArtifactCategory::Config,
            path: cfg_art.clone(),
            size_bytes: 120,
            reason: "cfg".into(),
        });
        st.handle_key(key(KeyCode::Enter), &guard);
        st.handle_key(key(KeyCode::Down), &guard);
        st.handle_key(key(KeyCode::Char('x')), &guard);
        match st.popup {
            Popup::ConfirmTrash { ref targets, .. } => assert_eq!(targets, &vec![cfg_art]),
            ref other => panic!("expected ConfirmTrash on artifact, got {other:?}"),
        }
    }

    #[test]
    fn restore_screen_lists_backups_inspects_restores_deletes_and_prunes() {
        use crate::backup::BackupSummary;

        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let guard = SafetyGuard::new(&paths, &Config::default());
        let root = paths.home.join("work");
        let mut st = TuiState::new(root, ViewTab::Files, true, paths.clone());
        st.fs_scanning = false;

        st.backups = (0..6u64)
            .map(|i| BackupSummary {
                archive_path: paths.backup_dir().join(format!("app-{i}.tar.gz")),
                file_name: format!("app-{i}.tar.gz"),
                target: format!("app-{i}"),
                created_unix_secs: 600 - i * 50,
                entry_count: (i as usize) + 1,
                archive_size_bytes: 1024 * (i + 1),
            })
            .collect();

        st.handle_key(
            KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL),
            &guard,
        );
        assert_eq!(st.active_screen, Some(ToolScreen::Restore));
        assert_eq!(st.visible_row_count(), 6);

        // 'i' emits InspectBackupArchive
        let eff_i = st.handle_key(key(KeyCode::Char('i')), &guard);
        assert!(matches!(eff_i, TuiEffect::InspectBackupArchive(_)));

        // Enter opens ConfirmRestore, 'y' emits ExecuteRestoreBackup
        st.handle_key(key(KeyCode::Enter), &guard);
        assert!(matches!(st.popup, Popup::ConfirmRestore { .. }));
        let eff_res = st.handle_key(key(KeyCode::Char('y')), &guard);
        assert!(matches!(eff_res, TuiEffect::ExecuteRestoreBackup(_)));

        // Space marks first archive, 'd' opens ConfirmDeleteBackups -> 'y' emits ExecuteDeleteBackups
        st.handle_key(key(KeyCode::Char(' ')), &guard);
        assert_eq!(st.marked_backups.len(), 1);
        st.handle_key(key(KeyCode::Char('d')), &guard);
        assert!(matches!(st.popup, Popup::ConfirmDeleteBackups { .. }));
        let eff_del = st.handle_key(key(KeyCode::Char('y')), &guard);
        match eff_del {
            TuiEffect::ExecuteDeleteBackups(paths_vec) => assert_eq!(paths_vec.len(), 1),
            other => panic!("expected ExecuteDeleteBackups, got {other:?}"),
        }

        // 'P' opens ConfirmPruneBackups targeting the 1 oldest archive (keep 5 newest)
        st.marked_backups.clear();
        st.handle_key(key(KeyCode::Char('P')), &guard);
        match st.popup {
            Popup::ConfirmPruneBackups {
                ref doomed,
                keep_count,
                ..
            } => {
                assert_eq!(keep_count, 5);
                assert_eq!(doomed.len(), 1);
                assert_eq!(doomed[0].file_name, "app-5.tar.gz");
            }
            ref other => panic!("expected ConfirmPruneBackups, got {other:?}"),
        }
        let eff_prune = st.handle_key(key(KeyCode::Char('y')), &guard);
        match eff_prune {
            TuiEffect::ExecuteDeleteBackups(paths_vec) => {
                assert_eq!(paths_vec, vec![paths.backup_dir().join("app-5.tar.gz")]);
            }
            other => panic!("expected ExecuteDeleteBackups from prune, got {other:?}"),
        }
    }

    #[test]
    fn health_screen_displays_all_categories_filters_marks_and_confirms_with_backup_toggle() {
        use crate::scanner::references::ConfigReference;
        use crate::scanner::{Artifact, ArtifactCategory, SystemHealthScan};

        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let guard = SafetyGuard::new(&paths, &Config::default());
        let mut st = TuiState::new(paths.home.clone(), ViewTab::Files, true, paths.clone());
        st.fs_scanning = false;

        let report = SystemHealthScan {
            broken_desktops: vec![Artifact {
                category: ArtifactCategory::Desktop,
                path: paths.data_dir.join("applications/dead.desktop"),
                size_bytes: 120,
                reason: "Broken .desktop launcher".into(),
            }],
            broken_systemd: vec![Artifact {
                category: ArtifactCategory::Systemd,
                path: paths.config_dir.join("systemd/user/dead.service"),
                size_bytes: 140,
                reason: "Broken systemd unit".into(),
            }],
            dead_symlinks: vec![Artifact {
                category: ArtifactCategory::Symlink,
                path: paths.home.join(".local/bin/dead-link"),
                size_bytes: 0,
                reason: "Dead symbolic link".into(),
            }],
            broken_mimeapps: vec![ConfigReference {
                path: paths.config_dir.join("mimeapps.list"),
                line_number: 4,
                line_preview: "text/plain=dead.desktop;".into(),
                is_mimeapps: true,
            }],
            manager_orphans: vec![("pacman".into(), "unused-lib".into())],
            orphan_residuals: vec![Artifact {
                category: ArtifactCategory::Config,
                path: paths.config_dir.join("ghost"),
                size_bytes: 512,
                reason: "Orphan residual".into(),
            }],
        };

        st.apply_health_result(report);
        st.handle_key(
            KeyEvent::new(KeyCode::Char('h'), KeyModifiers::CONTROL),
            &guard,
        );
        assert_eq!(st.active_screen, Some(ToolScreen::Health));
        assert_eq!(st.visible_row_count(), 6);

        // Filter by type:systemd
        st.handle_key(key(KeyCode::Char('f')), &guard);
        for ch in "type:systemd".chars() {
            st.handle_key(key(KeyCode::Char(ch)), &guard);
        }
        assert_eq!(st.visible_row_count(), 1);
        st.handle_key(key(KeyCode::Esc), &guard); // clear search bar
        assert_eq!(st.visible_row_count(), 6);

        // Mark first 2 entries with Space and open ConfirmHealthClean via 'd'
        st.handle_key(key(KeyCode::Char(' ')), &guard);
        st.handle_key(key(KeyCode::Char(' ')), &guard);
        assert_eq!(st.marked_health.len(), 2);
        st.handle_key(key(KeyCode::Char('d')), &guard);
        match st.popup {
            Popup::ConfirmHealthClean { ref entries, .. } => assert_eq!(entries.len(), 2),
            ref other => panic!("expected ConfirmHealthClean, got {other:?}"),
        }

        // 'b' toggles auto_backup before confirming 'y' -> ExecuteHealthClean
        assert!(st.auto_backup);
        st.handle_key(key(KeyCode::Char('b')), &guard);
        assert!(!st.auto_backup);
        let eff = st.handle_key(key(KeyCode::Char('y')), &guard);
        match eff {
            TuiEffect::ExecuteHealthClean { entries, backup } => {
                assert_eq!(entries.len(), 2);
                assert!(!backup);
            }
            other => panic!("expected ExecuteHealthClean, got {other:?}"),
        }
    }

    #[test]
    fn final_review_tool_screen_guards_left_h_bksp_b_and_stays_isolated() {
        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let guard = SafetyGuard::new(&paths, &Config::default());
        let root = paths.home.join("work");
        let mut st = TuiState::new(root.clone(), ViewTab::Files, true, paths);
        st.fs_scanning = false;
        st.fs_tree = Some(sample_tree(&root));

        // Dive into 'sub'
        st.handle_key(key(KeyCode::Enter), &guard);
        assert_eq!(st.fs_trail, vec![root.join("sub")]);

        // Open Trash tool screen and press h / Left / Backspace / < / b
        st.handle_key(
            KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL),
            &guard,
        );
        assert_eq!(st.active_screen, Some(ToolScreen::Trash));
        for k in [
            key(KeyCode::Char('h')),
            key(KeyCode::Left),
            key(KeyCode::Backspace),
            key(KeyCode::Char('<')),
        ] {
            let eff = st.handle_key(k, &guard);
            assert!(matches!(eff, TuiEffect::None));
        }
        let b_eff = st.handle_key(key(KeyCode::Char('b')), &guard);
        assert!(matches!(b_eff, TuiEffect::None));

        // Return to Files browser -> trail inside 'sub' must be completely untouched
        st.handle_key(key(KeyCode::Esc), &guard);
        assert_eq!(st.active_screen, None);
        assert_eq!(st.fs_trail, vec![root.join("sub")]);
    }

    fn test_file_node(path: PathBuf, size: u64) -> FsNode {
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_string();
        let is_hidden = name.starts_with('.');
        FsNode {
            name,
            path,
            apparent_size: size,
            disk_usage: size,
            item_count: 1,
            mtime_secs: 100,
            is_dir: false,
            is_symlink: false,
            is_hidden,
            is_cache: false,
            read_error: false,
            children: Vec::new(),
        }
    }

    fn test_dir_node(path: PathBuf, children: Vec<FsNode>) -> FsNode {
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_string();
        let is_hidden = name.starts_with('.');
        let apparent_size: u64 = children.iter().map(|c| c.apparent_size).sum();
        let disk_usage: u64 = children.iter().map(|c| c.disk_usage).sum();
        let item_count: u64 = 1 + children.iter().map(|c| c.item_count).sum::<u64>();
        FsNode {
            name,
            path,
            apparent_size,
            disk_usage,
            item_count,
            mtime_secs: 100,
            is_dir: true,
            is_symlink: false,
            is_hidden,
            is_cache: false,
            read_error: false,
            children,
        }
    }

    #[test]
    fn find_deep_basename_threshold_utf8_and_no_parent_flood() {
        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let root = paths.home.join("work");
        let tree = test_dir_node(
            root.clone(),
            vec![
                test_dir_node(
                    root.join("discord"),
                    vec![test_dir_node(
                        root.join("discord/Cache"),
                        vec![test_file_node(
                            root.join("discord/Cache/f_001.bin"),
                            2_000_000,
                        )],
                    )],
                ),
                test_dir_node(
                    root.join("usr"),
                    vec![test_dir_node(
                        root.join("usr/bin"),
                        vec![test_file_node(root.join("usr/bin/discord"), 512_000)],
                    )],
                ),
                test_dir_node(
                    root.join("docs"),
                    vec![test_file_node(root.join("docs/report.txt"), 1_000_000)],
                ),
                test_file_node(root.join("alpha.txt"), 128_000),
            ],
        );

        let mut st = TuiState::new(root, ViewTab::Files, true, paths);
        st.fs_scanning = false;
        st.fs_tree = Some(tree);
        st.filter_deep = true;

        // 1 plain ASCII char -> falls back to flat immediate children + Threshold status
        st.filter_query = "d".into();
        assert_eq!(st.deep_find_status(), Some(DeepFindStatus::Threshold));
        let names_one_char: Vec<String> = st
            .visible_rows()
            .into_iter()
            .filter_map(|r| match r {
                DisplayRow::FsChild { name, .. } => Some(name),
                _ => None,
            })
            .collect();
        assert_eq!(names_one_char, vec!["discord", "docs"]);

        // 1 multi-byte UTF-8 char ("日" is 3 bytes, 1 char) stays below 2-char threshold
        st.filter_query = "日".into();
        assert_eq!(st.deep_find_status(), Some(DeepFindStatus::Threshold));

        // Basename search "discord" matches only *discord* basenames, NOT Cache/f_001.bin
        st.filter_query = "discord".into();
        assert_eq!(
            st.deep_find_status(),
            Some(DeepFindStatus::Hits { shown: 2, total: 2 })
        );
        let discord_hits: Vec<String> = st
            .visible_rows()
            .into_iter()
            .filter_map(|r| match r {
                DisplayRow::FsChild { name, .. } => Some(name),
                _ => None,
            })
            .collect();
        assert_eq!(discord_hits, vec!["discord", "usr/bin/discord"]);

        // Explicit '/' token matches relative path
        st.filter_query = "discord/f_001".into();
        assert_eq!(
            st.deep_find_status(),
            Some(DeepFindStatus::Hits { shown: 1, total: 1 })
        );
        let slash_hits: Vec<String> = st
            .visible_rows()
            .into_iter()
            .filter_map(|r| match r {
                DisplayRow::FsChild { name, .. } => Some(name),
                _ => None,
            })
            .collect();
        assert_eq!(slash_hits, vec!["discord/Cache/f_001.bin"]);
    }

    #[test]
    fn find_deep_ranks_exact_and_shallow_across_subtree_caps_500_invalidates_cache() {
        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let root = paths.home.join("disk");
        let deep_files: Vec<FsNode> = (0..530)
            .map(|i| {
                test_file_node(
                    root.join(format!("aaa/l2/l3/l4/sub_foo_{i:03}.txt")),
                    1_048_576,
                )
            })
            .collect();
        let tree = test_dir_node(
            root.clone(),
            vec![
                test_dir_node(
                    root.join("aaa"),
                    vec![test_dir_node(
                        root.join("aaa/l2"),
                        vec![test_dir_node(
                            root.join("aaa/l2/l3"),
                            vec![test_dir_node(root.join("aaa/l2/l3/l4"), deep_files)],
                        )],
                    )],
                ),
                test_dir_node(
                    root.join("home"),
                    vec![
                        test_file_node(root.join("home/foo"), 4_096),
                        test_dir_node(
                            root.join("home/foo_notes"),
                            vec![test_file_node(
                                root.join("home/foo_notes/foo_bar.txt"),
                                8_192,
                            )],
                        ),
                    ],
                ),
            ],
        );

        let mut st = TuiState::new(root.clone(), ViewTab::Files, true, paths);
        st.fs_scanning = false;
        st.fs_tree = Some(tree);
        st.filter_deep = true;
        st.filter_query = "foo".into();

        let status = st.deep_find_status();
        assert!(matches!(
            status,
            Some(DeepFindStatus::Hits { shown: 500, total }) if total >= 533
        ));
        let rows = st.visible_rows();
        assert_eq!(rows.len(), 500);
        assert!(matches!(&rows[0], DisplayRow::FsChild { name, .. } if name == "home/foo"));
        assert!(matches!(&rows[1], DisplayRow::FsChild { name, .. } if name == "home/foo_notes"));

        // Size-only query (>2k) ignores depth and sorts largest first
        st.filter_query = ">2k".into();
        let sized_rows = st.visible_rows();
        assert!(matches!(&sized_rows[0], DisplayRow::FsChild { name, .. } if name == "aaa"));

        // Cache invalidation when removing a hit from deep results
        st.filter_query = "foo".into();
        assert_eq!(st.visible_row_count(), 500);
        st.remove_deleted_paths(&[root.join("home/foo")]);
        let refreshed_rows = st.visible_rows();
        assert!(refreshed_rows.iter().all(|r| match r {
            DisplayRow::FsChild { path, .. } => path != &root.join("home/foo"),
            _ => true,
        }));
    }

    #[test]
    fn find_flat_default_ctrl_f_and_reset_lifecycle() {
        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let guard = SafetyGuard::new(&paths, &Config::default());
        let root = paths.home.join("work");
        let mut st = TuiState::new(root.clone(), ViewTab::Files, true, paths);
        st.fs_scanning = false;
        st.fs_tree = Some(sample_tree(&root));

        // Default Find ('f') is flat
        assert!(!st.filter_deep);
        st.handle_key(key(KeyCode::Char('f')), &guard);
        for ch in "inner".chars() {
            st.handle_key(key(KeyCode::Char(ch)), &guard);
        }
        assert!(!st.filter_deep);
        assert_eq!(st.visible_row_count(), 0); // flat root has no 'inner'
        st.handle_key(key(KeyCode::Esc), &guard);
        assert!(!st.filter_active && st.filter_query.is_empty() && !st.filter_deep);

        // Ctrl+f from browser activates deep search; Enter locks it while preserving filter_deep
        st.handle_key(
            KeyEvent::new(KeyCode::Char('f'), KeyModifiers::CONTROL),
            &guard,
        );
        assert!(st.filter_active && st.filter_deep);
        for ch in "inner".chars() {
            st.handle_key(key(KeyCode::Char(ch)), &guard);
        }
        assert_eq!(st.visible_row_count(), 1);
        st.handle_key(key(KeyCode::Enter), &guard);
        assert!(!st.filter_active && st.filter_deep);
        assert_eq!(st.filter_query, "inner");

        // Esc clears locked query AND resets filter_deep back to false
        st.handle_key(key(KeyCode::Esc), &guard);
        assert!(st.filter_query.is_empty());
        assert!(!st.filter_deep);

        // ToolScreen (^t Trash) keeps filter flat even when Ctrl+f is pressed
        st.handle_key(
            KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL),
            &guard,
        );
        assert_eq!(st.active_screen, Some(ToolScreen::Trash));
        st.handle_key(
            KeyEvent::new(KeyCode::Char('f'), KeyModifiers::CONTROL),
            &guard,
        );
        assert!(!st.filter_deep);
    }

    #[test]
    fn final_review_find_fix_pass_cache_slash_threshold_and_empty_deep_esc() {
        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let guard = SafetyGuard::new(&paths, &Config::default());
        let root = paths.home.join("work");

        // 1. set_fs_tree invalidates cache even when replacement tree has identical root metrics
        let tree_a = test_dir_node(
            root.clone(),
            vec![test_dir_node(
                root.join("discord"),
                vec![test_dir_node(
                    root.join("discord/Cache"),
                    vec![test_file_node(root.join("discord/Cache/alpha.txt"), 1024)],
                )],
            )],
        );
        let tree_b = test_dir_node(
            root.clone(),
            vec![test_dir_node(
                root.join("discord"),
                vec![test_dir_node(
                    root.join("discord/Cache"),
                    vec![test_file_node(root.join("discord/Cache/bravo.txt"), 1024)],
                )],
            )],
        );

        let mut st = TuiState::new(root.clone(), ViewTab::Files, true, paths);
        st.fs_scanning = false;
        st.set_fs_tree(tree_a);
        st.filter_deep = true;
        st.filter_query = "alpha".into();
        assert_eq!(st.visible_row_count(), 1);

        st.set_fs_tree(tree_b);
        assert_eq!(st.visible_row_count(), 0);
        st.filter_query = "bravo".into();
        assert_eq!(st.visible_row_count(), 1);

        // 2. Bare "/" and "/d" stay below Threshold; "/discord/" works at depth >= 1
        st.filter_query = "/".into();
        assert_eq!(st.deep_find_status(), Some(DeepFindStatus::Threshold));
        st.filter_query = "/d".into();
        assert_eq!(st.deep_find_status(), Some(DeepFindStatus::Threshold));

        st.filter_query = "/discord/".into();
        let slash_dir_rows: Vec<String> = st
            .visible_rows()
            .into_iter()
            .filter_map(|r| match r {
                DisplayRow::FsChild { name, .. } => Some(name),
                _ => None,
            })
            .collect();
        assert!(
            slash_dir_rows
                .iter()
                .any(|n| n == "discord/Cache/bravo.txt")
        );

        // 3. Locked empty [deep] resets on first Esc without leaving current directory
        st.filter_query.clear();
        st.filter_deep = false;
        st.handle_key(key(KeyCode::Enter), &guard);
        assert_eq!(st.fs_trail, vec![root.join("discord")]);
        st.handle_key(
            KeyEvent::new(KeyCode::Char('f'), KeyModifiers::CONTROL),
            &guard,
        );
        st.handle_key(key(KeyCode::Enter), &guard);
        assert!(!st.filter_active && st.filter_query.is_empty() && st.filter_deep);

        st.handle_key(key(KeyCode::Esc), &guard);
        assert!(!st.filter_deep);
        assert_eq!(st.fs_trail, vec![root.join("discord")]);
        st.handle_key(key(KeyCode::Esc), &guard);
        assert!(st.fs_trail.is_empty());
    }

    #[test]
    fn files_trim_cache_ignores_project_system_and_nested_toolchain_caches() {
        use crate::ui::tui::scanner_bg::scan_fs_sync;
        use std::sync::atomic::AtomicBool;

        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let guard = SafetyGuard::new(&paths, &Config::default());

        let project_cache = paths.home.join("Projects/webapp/cache");
        let sys_cache = paths.system_var.join("cache/apt");
        let nested_pip_cache = paths.cache_dir.join("pip/http/cache");
        let user_cache = paths.cache_dir.join("chromium");
        let browser_gpu_cache = paths.config_dir.join("chromium/Default/GPUCache");

        for d in [
            &project_cache,
            &sys_cache,
            &nested_pip_cache,
            &user_cache,
            &browser_gpu_cache,
        ] {
            std::fs::create_dir_all(d).unwrap();
            std::fs::write(d.join("data.bin"), vec![1u8; 256]).unwrap();
        }

        let cancel = AtomicBool::new(false);
        let root_tree = scan_fs_sync(dir.path(), &paths, &cancel, &mut |_| {}).unwrap();
        let mut st = TuiState::new(
            dir.path().to_path_buf(),
            ViewTab::Files,
            true,
            paths.clone(),
        );
        st.fs_scanning = false;
        st.set_fs_tree(root_tree);

        st.handle_key(key(KeyCode::Char('T')), &guard);
        match &st.popup {
            Popup::ConfirmDelete { targets, .. } => {
                assert!(
                    !targets.contains(&project_cache),
                    "project cache folder must not be trimmed: {targets:?}"
                );
                assert!(
                    !targets.contains(&sys_cache),
                    "system /var/cache must not be trimmed: {targets:?}"
                );
                assert!(
                    !targets.contains(&nested_pip_cache),
                    "nested toolchain cache must not be trimmed: {targets:?}"
                );
                assert!(targets.contains(&user_cache));
                assert!(targets.contains(&browser_gpu_cache));
            }
            other => panic!("expected ConfirmDelete, got {other:?}"),
        }

        // Also ensure triggering T directly inside ~/.cache/pip does NOT trim nested caches!
        st.handle_key(key(KeyCode::Esc), &guard);
        let pip_tree =
            scan_fs_sync(&paths.cache_dir.join("pip"), &paths, &cancel, &mut |_| {}).unwrap();
        let mut st_pip = TuiState::new(
            paths.cache_dir.join("pip"),
            ViewTab::Files,
            true,
            paths.clone(),
        );
        st_pip.fs_scanning = false;
        st_pip.set_fs_tree(pip_tree);
        st_pip.handle_key(key(KeyCode::Char('T')), &guard);
        assert!(
            !matches!(st_pip.popup, Popup::ConfirmDelete { .. }),
            "expected no ConfirmDelete inside pip toolchain cache, got {:?}",
            st_pip.popup
        );
    }

    #[test]
    fn apps_trash_honors_marked_apps_and_standalone_binary_sizes() {
        use crate::pkgmanager::InstalledPackage;
        use crate::scanner::{Artifact, ArtifactCategory};
        use crate::ui::tui::scanner_bg::AppFootprint;

        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let guard = SafetyGuard::new(&paths, &Config::default());

        let appimage = paths.home.join("Applications/Obsidian.AppImage");
        let obs_cfg = paths.config_dir.join("obsidian");
        let foo_cfg = paths.config_dir.join("foo");
        std::fs::create_dir_all(appimage.parent().unwrap()).unwrap();
        std::fs::create_dir_all(&obs_cfg).unwrap();
        std::fs::create_dir_all(&foo_cfg).unwrap();
        std::fs::write(&appimage, vec![7u8; 2000]).unwrap();
        std::fs::write(obs_cfg.join("cfg.json"), vec![1u8; 500]).unwrap();
        std::fs::write(foo_cfg.join("foo.conf"), vec![2u8; 300]).unwrap();

        let mut st = TuiState::new(paths.home.clone(), ViewTab::Apps, true, paths.clone());
        st.apps_scanning = false;
        st.apps = vec![
            AppFootprint {
                name: "obsidian".into(),
                manager: "standalone".into(),
                is_orphan: false,
                packages: vec![InstalledPackage {
                    manager: "standalone",
                    canonical_id: "obsidian".into(),
                    display_name: "Obsidian".into(),
                    extra_identifiers: vec![],
                    uninstall_cmd: vec![],
                    standalone_paths: vec![appimage.clone()],
                    installed_size_bytes: 0,
                }],
                artifacts: vec![Artifact {
                    category: ArtifactCategory::Config,
                    path: obs_cfg.clone(),
                    size_bytes: 500,
                    reason: "config".into(),
                }],
                pkg_bytes: 0,
                residual_bytes: 500,
                total_bytes: 2500,
            },
            AppFootprint {
                name: "foo".into(),
                manager: "orphan".into(),
                is_orphan: true,
                packages: vec![],
                artifacts: vec![Artifact {
                    category: ArtifactCategory::Config,
                    path: foo_cfg.clone(),
                    size_bytes: 300,
                    reason: "orphan".into(),
                }],
                pkg_bytes: 0,
                residual_bytes: 300,
                total_bytes: 300,
            },
        ];

        // Mark both apps with Space
        st.handle_key(key(KeyCode::Char(' ')), &guard);
        st.handle_key(key(KeyCode::Char(' ')), &guard);
        assert_eq!(st.marked_apps.len(), 2);

        st.handle_key(key(KeyCode::Char('x')), &guard);
        match st.popup {
            Popup::ConfirmTrash {
                ref targets,
                total_bytes,
                ..
            } => {
                assert!(targets.contains(&obs_cfg));
                assert!(targets.contains(&appimage));
                assert!(targets.contains(&foo_cfg));
                assert_eq!(total_bytes, 2800);
            }
            ref other => panic!("expected ConfirmTrash for marked apps, got {other:?}"),
        }
    }

    #[test]
    fn apps_top_level_ctrl_f_skips_deep_and_non_files_find_supports_unicode_and_enter_nav() {
        use crate::backup::BackupSummary;
        use crate::scanner::Artifact;
        use crate::trash::TrashItem;
        use crate::ui::tui::scanner_bg::{AppFootprint, FsNode};

        let dir = TempDir::new().unwrap();
        let paths = SystemPaths::from_root(dir.path());
        let guard = SafetyGuard::new(&paths, &Config::default());

        // 1. Ctrl+f on top-level Apps must NOT enable filter_deep
        let mut st = TuiState::new(paths.home.clone(), ViewTab::Apps, true, paths.clone());
        st.apps_scanning = false;
        st.apps = vec![AppFootprint {
            name: "ÜberBrowser".into(),
            manager: "flatpak".into(),
            is_orphan: false,
            packages: vec![],
            artifacts: vec![Artifact {
                category: crate::scanner::ArtifactCategory::Config,
                path: paths.config_dir.join("ÜberCfg"),
                size_bytes: 100,
                reason: "Über config".into(),
            }],
            pkg_bytes: 0,
            residual_bytes: 100,
            total_bytes: 100,
        }];
        st.handle_key(
            KeyEvent::new(KeyCode::Char('f'), KeyModifiers::CONTROL),
            &guard,
        );
        assert!(st.filter_active);
        assert!(
            !st.filter_deep,
            "top-level Apps must not enable no-op filter_deep"
        );

        // 2. Unicode case-insensitive search outside Files (Apps, App artifacts, Trash, Restore, Health)
        st.filter_query = "überbrowser".into();
        assert_eq!(st.visible_row_count(), 1);
        st.filter_query = "ÜBERBROWSER".into();
        assert_eq!(st.visible_row_count(), 1);

        st.selected_app_name = Some("ÜberBrowser".into());
        st.filter_query = "übercfg".into();
        // `..` parent row + 1 matched artifact
        assert_eq!(st.visible_row_count(), 2);
        st.selected_app_name = None;

        st.trash_items = vec![TrashItem {
            id: "ÜmlautItem".into(),
            info_path: paths.data_dir.join("Trash/info/u.trashinfo"),
            data_path: paths.data_dir.join("Trash/files/u"),
            original_path: paths.home.join("ÜberFile"),
            deletion_date: "2026-01-01".into(),
            deleted_unix_secs: 1,
            size_bytes: 64,
            is_dir: false,
            is_symlink: false,
        }];
        st.active_screen = Some(ToolScreen::Trash);
        st.filter_query = "überfile".into();
        assert_eq!(st.visible_row_count(), 1);

        st.backups = vec![BackupSummary {
            file_name: "ÜberApp.tar.gz".into(),
            archive_path: paths.backup_dir().join("ÜberApp.tar.gz"),
            created_unix_secs: 1,
            target: "ÜberApp".into(),
            entry_count: 1,
            archive_size_bytes: 128,
        }];
        st.active_screen = Some(ToolScreen::Restore);
        st.filter_query = "überapp".into();
        assert_eq!(st.visible_row_count(), 1);

        st.health_items = vec![HealthEntry {
            id: "h1".into(),
            kind: HealthKind::BrokenDesktop,
            label: "ÜberDesktop.desktop".into(),
            path: None,
            size_bytes: 10,
            reason: "Über missing".into(),
        }];
        st.active_screen = Some(ToolScreen::Health);
        st.filter_query = "überdesktop".into();
        assert_eq!(st.visible_row_count(), 1);

        // 3. enter_selected clears filter BEFORE navigating from deep hit into target directory
        st.active_screen = None;
        st.active_tab = ViewTab::Files;
        st.fs_scanning = false;
        let sub_dir = paths.home.join("alpha/nested");
        let deep_file = sub_dir.join("needle.txt");
        let root_node = FsNode {
            name: "home".into(),
            path: paths.home.clone(),
            apparent_size: 10,
            disk_usage: 10,
            item_count: 3,
            mtime_secs: 0,
            is_dir: true,
            is_symlink: false,
            is_hidden: false,
            is_cache: false,
            read_error: false,
            children: vec![FsNode {
                name: "alpha".into(),
                path: paths.home.join("alpha"),
                apparent_size: 10,
                disk_usage: 10,
                item_count: 2,
                mtime_secs: 0,
                is_dir: true,
                is_symlink: false,
                is_hidden: false,
                is_cache: false,
                read_error: false,
                children: vec![FsNode {
                    name: "nested".into(),
                    path: sub_dir.clone(),
                    apparent_size: 10,
                    disk_usage: 10,
                    item_count: 1,
                    mtime_secs: 0,
                    is_dir: true,
                    is_symlink: false,
                    is_hidden: false,
                    is_cache: false,
                    read_error: false,
                    children: vec![FsNode {
                        name: "needle.txt".into(),
                        path: deep_file.clone(),
                        apparent_size: 10,
                        disk_usage: 10,
                        item_count: 1,
                        mtime_secs: 0,
                        is_dir: false,
                        is_symlink: false,
                        is_hidden: false,
                        is_cache: false,
                        read_error: false,
                        children: vec![],
                    }],
                }],
            }],
        };
        st.set_fs_tree(root_node);
        st.filter_active = false;
        st.cursor = 0;
        st.filter_deep = true;
        st.filter_query = "needle".into();
        st.handle_key(key(KeyCode::Enter), &guard);
        assert_eq!(st.current_dir_path(), sub_dir);
        assert!(st.filter_query.is_empty());
        assert!(!st.filter_deep);
    }
}
